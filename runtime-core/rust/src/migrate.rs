//! Declarative environment migration: `svbox migrate export | inspect | plan | restore`.
//!
//! **The migration law.** A proot guest's system tree must never become a virtual machine's
//! disk image: every file in it is owned by the Android app uid and only *looks* like root's,
//! hard links are emulated with symlinks, and device nodes do not exist. So a migration carries
//! two different things:
//!
//! * the **system** as a description (`manifest.json`): which packages were installed by hand,
//!   which extra components were provisioned, which dotfiles exist, and the runtime, network and
//!   power settings. The target rebuilds its system from that description with its own package
//!   manager and its own, real, file ownership;
//! * the **user data** as data (`userdata.tar.gz`): `/home` and `/workspace`, nothing else.
//!   Owners are not recorded (they were fake); the plan says who should own what on the target.
//!
//! A bundle is a directory:
//!
//! ```text
//! manifest.json      description of the source and of the archive
//! index.jsonl        one line per archived entry: path, type, size, mode, SHA-256
//! userdata.tar.gz    home/... and workspace/... (GNU tar, gzip)
//! reconstruct.sh     written by `plan`: the steps for a target, as a script to read and run
//! ```

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "spatialvbox-migration";
pub const FORMAT_VERSION: u32 = 1;
/// The only directories whose content is carried as data.
pub const DATA_ROOTS: [&str; 2] = ["home", "workspace"];
pub const MANIFEST_FILE: &str = "manifest.json";
pub const INDEX_FILE: &str = "index.jsonl";
pub const ARCHIVE_FILE: &str = "userdata.tar.gz";
pub const PLAN_FILE: &str = "reconstruct.sh";
pub const LAW: &str = "The system layer is rebuilt from this manifest (packages, provisioned components, settings). Only /home and /workspace are carried as data, without their (fake) owners.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub backend: String,
    pub guest_os: String,
    pub arch: String,
    pub app_version: String,
    pub rootfs_stamp: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Packages {
    /// `apt` for the Ubuntu guest.
    pub manager: String,
    /// Packages the user (or provisioning) asked for; dependencies are left to the target.
    pub manual: Vec<String>,
    /// Number of installed packages, for information.
    pub installed_count: u32,
    /// Lines describing the package sources in use.
    pub sources: Vec<String>,
}

/// Something in the system tree that no package owns (built or unpacked by provisioning).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extra {
    pub path: String,
    /// How to get it again on the target.
    pub rebuild: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dotfile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    /// Carried in the archive (it lives under /home) or only listed (root's home is system).
    pub carried: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Userdata {
    pub archive: String,
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub index: String,
    pub index_sha256: String,
    pub roots: Vec<String>,
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    /// Bytes of file content before compression.
    pub content_bytes: u64,
    /// Emulated hard links (proot link2symlink) stored as the regular files they stand for.
    pub materialized_links: u64,
    pub skipped: Vec<Skipped>,
    /// Top-level entries of /home: the accounts the target must create.
    pub home_users: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub created_ms: u64,
    pub law: String,
    pub source: Source,
    pub packages: Packages,
    pub extras: Vec<Extra>,
    pub dotfiles: Vec<Dotfile>,
    /// The core's settings (`config.json`): power, network, RAM, guest, desktop, GPU.
    pub settings: serde_json::Value,
    /// Fingerprints of the authorized SSH keys (the keys themselves are public and re-added by
    /// the user; private host keys never leave the device).
    pub ssh_key_fingerprints: Vec<String>,
    pub userdata: Userdata,
}

/// One archived entry (`index.jsonl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    /// `file`, `dir` or `symlink`.
    pub kind: String,
    pub bytes: u64,
    /// Permission bits in octal.
    pub mode: String,
    pub mtime: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

// ---- tar -------------------------------------------------------------------------------------------

const BLOCK: usize = 512;

fn octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    if value < 1u64 << (3 * digits as u32).min(63) {
        let text = format!("{value:0digits$o}");
        field[..digits].copy_from_slice(text.as_bytes());
        field[digits] = 0;
    } else {
        // GNU base-256 for values that do not fit in octal (files of 8 GiB and more).
        field.fill(0);
        field[0] = 0x80;
        let bytes = value.to_be_bytes();
        let start = field.len() - bytes.len();
        field[start..].copy_from_slice(&bytes);
    }
}

fn header(name: &[u8], kind: u8, size: u64, mode: u32, mtime: i64, link: &[u8]) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
    octal(&mut block[100..108], (mode & 0o7777) as u64);
    // Owners are not carried: the source's were fake. The target assigns its own.
    octal(&mut block[108..116], 0);
    octal(&mut block[116..124], 0);
    octal(&mut block[124..136], size);
    octal(&mut block[136..148], mtime.max(0) as u64);
    block[156] = kind;
    block[157..157 + link.len().min(100)].copy_from_slice(&link[..link.len().min(100)]);
    block[257..263].copy_from_slice(b"ustar ");
    block[263..265].copy_from_slice(b" \0");
    // Checksum: the sum of all bytes with the checksum field as spaces.
    block[148..156].fill(b' ');
    let sum: u32 = block.iter().map(|byte| *byte as u32).sum();
    block[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    block[154] = 0;
    block[155] = b' ';
    block
}

fn pad(writer: &mut impl Write, written: u64) -> io::Result<()> {
    let rest = (BLOCK as u64 - written % BLOCK as u64) % BLOCK as u64;
    writer.write_all(&vec![0u8; rest as usize])
}

/// Writes the header of one member, preceded by GNU long-name / long-link members when the
/// name or the link target does not fit the classic 100 bytes.
fn write_member(writer: &mut impl Write, name: &str, kind: u8, size: u64, mode: u32, mtime: i64, link: &str) -> io::Result<()> {
    for (text, long_kind) in [(link, b'K'), (name, b'L')] {
        if text.len() > 100 {
            let mut data = text.as_bytes().to_vec();
            data.push(0);
            writer.write_all(&header(b"././@LongLink", long_kind, data.len() as u64, 0o644, 0, b""))?;
            writer.write_all(&data)?;
            pad(writer, data.len() as u64)?;
        }
    }
    writer.write_all(&header(name.as_bytes(), kind, size, mode, mtime, link.as_bytes()))
}

fn parse_octal(field: &[u8]) -> u64 {
    if field.first().map(|byte| byte & 0x80 != 0).unwrap_or(false) {
        return field[field.len() - 8..].iter().fold(0u64, |acc, byte| acc << 8 | *byte as u64);
    }
    field.iter().take_while(|byte| **byte != 0 && **byte != b' ').filter(|byte| byte.is_ascii_digit()).fold(0u64, |acc, byte| acc * 8 + (*byte - b'0') as u64)
}

fn field_text(field: &[u8]) -> String {
    let end = field.iter().position(|byte| *byte == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// One member of an archive being read.
struct Member {
    name: String,
    kind: u8,
    size: u64,
    mode: u32,
    mtime: i64,
    link: String,
}

/// Reads the next member header; `Ok(None)` at the end of the archive.
fn read_member(reader: &mut impl Read) -> io::Result<Option<Member>> {
    let (mut long_name, mut long_link) = (None, None);
    loop {
        let mut block = [0u8; BLOCK];
        match reader.read_exact(&mut block) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error),
        }
        if block.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let stored = parse_octal(&block[148..156]) as u32;
        let mut check = block;
        check[148..156].fill(b' ');
        if check.iter().map(|byte| *byte as u32).sum::<u32>() != stored {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "tar header checksum mismatch"));
        }
        let size = parse_octal(&block[124..136]);
        let kind = block[156];
        if kind == b'L' || kind == b'K' {
            let mut data = vec![0u8; size as usize];
            reader.read_exact(&mut data)?;
            let mut skip = vec![0u8; ((BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64) as usize];
            reader.read_exact(&mut skip)?;
            let text = field_text(&data);
            if kind == b'L' {
                long_name = Some(text);
            } else {
                long_link = Some(text);
            }
            continue;
        }
        return Ok(Some(Member {
            name: long_name.unwrap_or_else(|| field_text(&block[..100])),
            kind,
            size,
            mode: parse_octal(&block[100..108]) as u32,
            mtime: parse_octal(&block[136..148]) as i64,
            link: long_link.unwrap_or_else(|| field_text(&block[157..257])),
        }));
    }
}

// ---- system facts ----------------------------------------------------------------------------------

/// Shell script the daemon runs inside the guest to describe its system layer.
pub const SYSTEM_LISTING_SCRIPT: &str = r#"echo '##MANUAL'; apt-mark showmanual 2>/dev/null | sort
echo '##COUNT'; dpkg-query -W -f='x\n' 2>/dev/null | wc -l
echo '##SOURCES'; grep -h -E '^(URIs|Suites|Components|deb )' /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null
echo '##EXTRAS'; find /opt /usr/local -mindepth 2 -maxdepth 2 2>/dev/null | sort"#;

/// How a component outside the package manager is obtained again.
fn rebuild_hint(path: &str) -> &'static str {
    match path {
        "/opt/svbox/turnip" => "Mesa Turnip for the guest: tools/stage2/build-turnip-guest.sh, then tools/stage2/provision-guest.sh",
        "/opt/svbox/code-server" => "tools/stage2/install-code-server.sh (pinned release)",
        "/usr/local/bin/svbox-scanout" | "/usr/local/bin/svbox-wl-zerocopy" => "test client compiled by the provisioning scripts (tools/stage2, tools/stage3)",
        "/usr/local/bin/tailscale" | "/usr/local/bin/tailscaled" => "tools/stage1/install-tailscale.sh (pinned release)",
        "/usr/local/lib/svbox" | "/usr/local/bin/svbox-guest-agent" => "installed by the SpatialVBox core at every start; nothing to do",
        _ => "not owned by a package: reinstall it by hand if it is still needed",
    }
}

/// Parses the output of [`SYSTEM_LISTING_SCRIPT`].
pub fn parse_system_listing(text: &str) -> (Packages, Vec<Extra>) {
    let mut packages = Packages { manager: "apt".into(), ..Packages::default() };
    let mut extras = Vec::new();
    let mut section = "";
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(name) = line.strip_prefix("##") {
            section = match name {
                "MANUAL" => "manual",
                "COUNT" => "count",
                "SOURCES" => "sources",
                "EXTRAS" => "extras",
                _ => "",
            };
            continue;
        }
        match section {
            // Package names are restricted so that the plan's command line is safe to run.
            "manual" if line.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.:".contains(&b)) => packages.manual.push(line.to_string()),
            "count" => packages.installed_count = line.parse().unwrap_or(0),
            "sources" => packages.sources.push(line.to_string()),
            "extras" => extras.push(Extra { path: line.to_string(), rebuild: rebuild_hint(line).to_string() }),
            _ => {}
        }
    }
    (packages, extras)
}

// ---- export ----------------------------------------------------------------------------------------

/// Whether a symlink is proot's stand-in for a hard link (its target is a `.l2s.` file).
pub fn is_emulated_hardlink(target: &Path) -> bool {
    target.file_name().and_then(|name| name.to_str()).map(|name| name.starts_with(".l2s.")).unwrap_or(false) || target.components().any(|component| component.as_os_str() == ".l2s")
}

struct Exporter<W: Write> {
    tar: W,
    index: Vec<Entry>,
    stats: Userdata,
}

impl<W: Write> Exporter<W> {
    fn add_tree(&mut self, host: &Path, archived: &str) -> io::Result<()> {
        let meta = fs::symlink_metadata(host)?;
        let mode = meta.permissions().mode() & 0o7777;
        if meta.is_dir() {
            write_member(&mut self.tar, &format!("{archived}/"), b'5', 0, mode, meta.mtime(), "")?;
            self.index.push(Entry { path: archived.to_string(), kind: "dir".into(), bytes: 0, mode: format!("{mode:o}"), mtime: meta.mtime(), sha256: String::new(), target: String::new() });
            self.stats.dirs += 1;
            let mut children: Vec<_> = match fs::read_dir(host) {
                Ok(entries) => entries.flatten().map(|entry| entry.file_name()).collect(),
                Err(error) => {
                    self.stats.skipped.push(Skipped { path: archived.to_string(), reason: format!("unreadable directory: {error}") });
                    return Ok(());
                }
            };
            // A fixed order makes two exports of the same tree byte-identical.
            children.sort();
            for child in children {
                let name = child.to_string_lossy();
                self.add_tree(&host.join(&child), &format!("{archived}/{name}"))?;
            }
            return Ok(());
        }
        if meta.file_type().is_symlink() {
            let target = fs::read_link(host)?;
            if is_emulated_hardlink(&target) {
                // A hard link under proot: store the content it stands for.
                return match fs::metadata(host) {
                    Ok(real) if real.is_file() => {
                        self.stats.materialized_links += 1;
                        self.add_file(host, archived, &real)
                    }
                    _ => {
                        self.stats.skipped.push(Skipped { path: archived.to_string(), reason: "emulated hard link without content".into() });
                        Ok(())
                    }
                };
            }
            let target = target.to_string_lossy().into_owned();
            write_member(&mut self.tar, archived, b'2', 0, 0o777, meta.mtime(), &target)?;
            self.index.push(Entry { path: archived.to_string(), kind: "symlink".into(), bytes: 0, mode: "777".into(), mtime: meta.mtime(), sha256: String::new(), target });
            self.stats.symlinks += 1;
            return Ok(());
        }
        if meta.is_file() {
            return self.add_file(host, archived, &meta);
        }
        let kind = meta.file_type();
        let reason = if kind.is_fifo() {
            "named pipe"
        } else if kind.is_socket() {
            "socket"
        } else if kind.is_char_device() || kind.is_block_device() {
            "device node"
        } else {
            "special file"
        };
        self.stats.skipped.push(Skipped { path: archived.to_string(), reason: format!("{reason}: runtime state, not data") });
        Ok(())
    }

    fn add_file(&mut self, host: &Path, archived: &str, meta: &fs::Metadata) -> io::Result<()> {
        let mut file = match fs::File::open(host) {
            Ok(file) => file,
            Err(error) => {
                self.stats.skipped.push(Skipped { path: archived.to_string(), reason: format!("unreadable: {error}") });
                return Ok(());
            }
        };
        let mode = meta.permissions().mode() & 0o7777;
        let size = meta.len();
        write_member(&mut self.tar, archived, b'0', size, mode, meta.mtime(), "")?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut copied = 0u64;
        while copied < size {
            let want = buffer.len().min((size - copied) as usize);
            let read = file.read(&mut buffer[..want])?;
            if read == 0 {
                // The file shrank while it was read: keep the archive well formed.
                let rest = vec![0u8; (size - copied) as usize];
                self.tar.write_all(&rest)?;
                hasher.update(&rest);
                self.stats.skipped.push(Skipped { path: archived.to_string(), reason: "changed while it was exported; padded with zeros".into() });
                break;
            }
            hasher.update(&buffer[..read]);
            self.tar.write_all(&buffer[..read])?;
            copied += read as u64;
        }
        pad(&mut self.tar, size)?;
        self.index.push(Entry { path: archived.to_string(), kind: "file".into(), bytes: size, mode: format!("{mode:o}"), mtime: meta.mtime(), sha256: hex(&hasher.finalize()), target: String::new() });
        self.stats.files += 1;
        self.stats.content_bytes += size;
        Ok(())
    }
}

/// What the caller knows about the system (collected by the daemon inside the guest).
#[derive(Clone, Debug, Default)]
pub struct SystemFacts {
    pub source: Source,
    pub packages: Packages,
    pub extras: Vec<Extra>,
    pub settings: serde_json::Value,
    pub ssh_key_fingerprints: Vec<String>,
    /// Host directory of root's home, inventoried but not carried.
    pub root_home: Option<PathBuf>,
}

/// Top-level dotfiles of a home directory.
fn dotfiles_of(host_home: &Path, guest_home: &str, carried: bool) -> Vec<Dotfile> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(host_home) else { return found };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if !name.starts_with('.') || !meta.is_file() {
            continue;
        }
        found.push(Dotfile { path: format!("{guest_home}/{name}"), bytes: meta.len(), sha256: sha256_file(&entry.path()).unwrap_or_default(), carried });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// Writes a bundle into `out`. `home` and `workspace` are the host directories behind the
/// guest's `/home` and `/workspace`. Nothing else is read as data.
pub fn export(home: &Path, workspace: &Path, out: &Path, facts: &SystemFacts, now_ms: u64) -> Result<Manifest, String> {
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let archive_path = out.join(ARCHIVE_FILE);
    let file = fs::File::create(&archive_path).map_err(|e| format!("{}: {e}", archive_path.display()))?;
    let mut exporter = Exporter { tar: GzEncoder::new(io::BufWriter::new(file), flate2::Compression::fast()), index: Vec::new(), stats: Userdata::default() };
    for (root, host) in DATA_ROOTS.iter().zip([home, workspace]) {
        if host.is_dir() {
            exporter.add_tree(host, root).map_err(|e| format!("archiving /{root}: {e}"))?;
        }
    }
    // End of archive: two zero blocks.
    exporter.tar.write_all(&[0u8; BLOCK * 2]).map_err(|e| e.to_string())?;
    exporter.tar.finish().and_then(|mut inner| inner.flush()).map_err(|e| format!("finishing the archive: {e}"))?;

    let index_path = out.join(INDEX_FILE);
    let mut index_text = String::new();
    for entry in &exporter.index {
        index_text.push_str(&serde_json::to_string(entry).map_err(|e| e.to_string())?);
        index_text.push('\n');
    }
    fs::write(&index_path, &index_text).map_err(|e| format!("{}: {e}", index_path.display()))?;

    let mut userdata = exporter.stats;
    userdata.archive = ARCHIVE_FILE.into();
    userdata.archive_sha256 = sha256_file(&archive_path).map_err(|e| e.to_string())?;
    userdata.archive_bytes = fs::metadata(&archive_path).map(|meta| meta.len()).unwrap_or(0);
    userdata.index = INDEX_FILE.into();
    userdata.index_sha256 = hex(&Sha256::digest(index_text.as_bytes()));
    userdata.roots = DATA_ROOTS.iter().map(|root| root.to_string()).collect();
    userdata.home_users = fs::read_dir(home).map(|entries| entries.flatten().filter(|entry| entry.path().is_dir()).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    userdata.home_users.sort();

    let mut dotfiles = Vec::new();
    if let Some(root_home) = &facts.root_home {
        dotfiles.extend(dotfiles_of(root_home, "/root", false));
    }
    for user in &userdata.home_users {
        dotfiles.extend(dotfiles_of(&home.join(user), &format!("/home/{user}"), true));
    }
    let manifest = Manifest {
        format: FORMAT.into(),
        version: FORMAT_VERSION,
        created_ms: now_ms,
        law: LAW.into(),
        source: facts.source.clone(),
        packages: facts.packages.clone(),
        extras: facts.extras.clone(),
        dotfiles,
        settings: facts.settings.clone(),
        ssh_key_fingerprints: facts.ssh_key_fingerprints.clone(),
        userdata,
    };
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(out.join(MANIFEST_FILE), text).map_err(|e| format!("manifest: {e}"))?;
    Ok(manifest)
}

// ---- inspect ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Inspection {
    pub ok: bool,
    pub problems: Vec<String>,
    pub entries: u64,
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub content_bytes: u64,
    pub files_verified: u64,
    pub manual_packages: usize,
    pub extras: usize,
    pub dotfiles: usize,
    pub skipped: usize,
    pub roots: Vec<String>,
}

pub fn load_manifest(bundle: &Path) -> Result<Manifest, String> {
    let text = fs::read_to_string(bundle.join(MANIFEST_FILE)).map_err(|e| format!("{}: {e}", bundle.join(MANIFEST_FILE).display()))?;
    let manifest: Manifest = serde_json::from_str(&text).map_err(|e| format!("manifest.json: {e}"))?;
    if manifest.format != FORMAT {
        return Err(format!("not a SpatialVBox migration bundle (format '{}')", manifest.format));
    }
    if manifest.version != FORMAT_VERSION {
        return Err(format!("bundle version {} is not supported (this tool reads version {FORMAT_VERSION})", manifest.version));
    }
    Ok(manifest)
}

pub fn load_index(bundle: &Path) -> Result<Vec<Entry>, String> {
    let file = fs::File::open(bundle.join(INDEX_FILE)).map_err(|e| format!("{INDEX_FILE}: {e}"))?;
    BufReader::new(file).lines().enumerate().map(|(number, line)| serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| format!("{INDEX_FILE} line {}: {e}", number + 1))).collect()
}

/// A path inside the archive is acceptable only below one of the data roots, with no way out.
pub fn lawful_path(path: &str) -> bool {
    // Checked on the text itself: path normalisation must not get a say in what is allowed.
    let mut segments = path.trim_end_matches('/').split('/');
    let first_ok = segments.next().map(|first| DATA_ROOTS.contains(&first)).unwrap_or(false);
    first_ok && segments.all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// Walks the archive, calling `visit` for every member with a reader of its content.
fn walk_archive(bundle: &Path, mut visit: impl FnMut(&Member, &mut dyn Read) -> Result<(), String>) -> Result<(), String> {
    let file = fs::File::open(bundle.join(ARCHIVE_FILE)).map_err(|e| format!("{ARCHIVE_FILE}: {e}"))?;
    let mut reader = GzDecoder::new(BufReader::new(file));
    while let Some(member) = read_member(&mut reader).map_err(|e| format!("reading the archive: {e}"))? {
        {
            let mut content = (&mut reader).take(member.size);
            visit(&member, &mut content)?;
            // Whatever the visitor left unread.
            io::copy(&mut content, &mut io::sink()).map_err(|e| e.to_string())?;
        }
        let rest = (BLOCK as u64 - member.size % BLOCK as u64) % BLOCK as u64;
        io::copy(&mut (&mut reader).take(rest), &mut io::sink()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Verifies a bundle against itself: checksums of archive and index, every archived file
/// against the index, and the migration law.
pub fn inspect(bundle: &Path) -> Result<Inspection, String> {
    let manifest = load_manifest(bundle)?;
    let mut report = Inspection { manual_packages: manifest.packages.manual.len(), extras: manifest.extras.len(), dotfiles: manifest.dotfiles.len(), skipped: manifest.userdata.skipped.len(), roots: manifest.userdata.roots.clone(), ..Inspection::default() };
    let mut problems = Vec::new();
    for root in &manifest.userdata.roots {
        if !DATA_ROOTS.contains(&root.as_str()) {
            problems.push(format!("the manifest lists '/{root}' as data: only /home and /workspace may be carried"));
        }
    }
    match sha256_file(&bundle.join(ARCHIVE_FILE)) {
        Ok(actual) if actual == manifest.userdata.archive_sha256 => {}
        Ok(actual) => problems.push(format!("{ARCHIVE_FILE} has SHA-256 {actual}, the manifest says {}", manifest.userdata.archive_sha256)),
        Err(error) => problems.push(format!("{ARCHIVE_FILE}: {error}")),
    }
    match fs::read(bundle.join(INDEX_FILE)) {
        Ok(bytes) if hex(&Sha256::digest(&bytes)) == manifest.userdata.index_sha256 => {}
        Ok(_) => problems.push(format!("{INDEX_FILE} does not match the checksum in the manifest")),
        Err(error) => problems.push(format!("{INDEX_FILE}: {error}")),
    }
    let index: BTreeMap<String, Entry> = load_index(bundle)?.into_iter().map(|entry| (entry.path.clone(), entry)).collect();
    let mut seen = std::collections::BTreeSet::new();
    walk_archive(bundle, |member, content| {
        let path = member.name.trim_end_matches('/').to_string();
        report.entries += 1;
        if !lawful_path(&path) {
            problems.push(format!("'{path}' is outside /home and /workspace: the archive violates the migration law"));
            return Ok(());
        }
        let Some(entry) = index.get(&path) else {
            problems.push(format!("'{path}' is in the archive but not in the index"));
            return Ok(());
        };
        seen.insert(path.clone());
        match member.kind {
            b'5' => report.dirs += 1,
            b'2' => {
                report.symlinks += 1;
                if entry.target != member.link {
                    problems.push(format!("'{path}' links to '{}', the index says '{}'", member.link, entry.target));
                }
            }
            b'0' | 0 => {
                report.files += 1;
                report.content_bytes += member.size;
                let mut hasher = Sha256::new();
                io::copy(content, &mut hasher).map_err(|e| e.to_string())?;
                if hex(&hasher.finalize()) == entry.sha256 && member.size == entry.bytes {
                    report.files_verified += 1;
                } else {
                    problems.push(format!("'{path}' does not match its checksum in the index"));
                }
            }
            other => problems.push(format!("'{path}' has member type {:?}, which a bundle never contains", other as char)),
        }
        Ok(())
    })?;
    for path in index.keys().filter(|path| !seen.contains(*path)) {
        problems.push(format!("'{path}' is in the index but missing from the archive"));
    }
    if report.files != manifest.userdata.files {
        problems.push(format!("the archive holds {} files, the manifest says {}", report.files, manifest.userdata.files));
    }
    report.ok = problems.is_empty();
    report.problems = problems;
    Ok(report)
}

// ---- restore ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Restored {
    pub into: String,
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub bytes: u64,
    pub verified: u64,
    pub mismatches: Vec<String>,
}

/// Unpacks the user data into `into` (creating `into/home` and `into/workspace`) and checks
/// every restored file against the index. On a target system `into` is `/`; for a rehearsal it
/// is any empty directory. Owners are whoever runs the restore: the plan sets the real ones.
pub fn restore(bundle: &Path, into: &Path) -> Result<Restored, String> {
    let inspection = inspect(bundle)?;
    if !inspection.ok {
        return Err(format!("the bundle does not pass inspection: {}", inspection.problems.join("; ")));
    }
    fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let index: BTreeMap<String, Entry> = load_index(bundle)?.into_iter().map(|entry| (entry.path.clone(), entry)).collect();
    let mut report = Restored { into: into.to_string_lossy().into_owned(), ..Restored::default() };
    // Directory modes are applied last: a read-only directory must still receive its files.
    let mut dir_modes: Vec<(PathBuf, u32)> = Vec::new();
    walk_archive(bundle, |member, content| {
        let path = member.name.trim_end_matches('/');
        if !lawful_path(path) {
            return Err(format!("refusing to restore '{path}'"));
        }
        let target = into.join(path);
        match member.kind {
            b'5' => {
                fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
                dir_modes.push((target, member.mode));
                report.dirs += 1;
            }
            b'2' => {
                let _ = fs::remove_file(&target);
                std::os::unix::fs::symlink(&member.link, &target).map_err(|e| format!("{}: {e}", target.display()))?;
                report.symlinks += 1;
            }
            _ => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                let mut file = fs::File::create(&target).map_err(|e| format!("{}: {e}", target.display()))?;
                let mut hasher = Sha256::new();
                let mut buffer = vec![0u8; 256 * 1024];
                loop {
                    let read = content.read(&mut buffer).map_err(|e| e.to_string())?;
                    if read == 0 {
                        break;
                    }
                    hasher.update(&buffer[..read]);
                    file.write_all(&buffer[..read]).map_err(|e| format!("{}: {e}", target.display()))?;
                }
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(member.mode & 0o7777));
                // Build tools compare modification times: keep them.
                let _ = file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(member.mtime.max(0) as u64));
                report.files += 1;
                report.bytes += member.size;
                if index.get(path).map(|entry| entry.sha256 == hex(&hasher.finalize())).unwrap_or(false) {
                    report.verified += 1;
                } else {
                    report.mismatches.push(path.to_string());
                }
            }
        }
        Ok(())
    })?;
    for (dir, mode) in dir_modes.into_iter().rev() {
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode & 0o7777));
    }
    Ok(report)
}

// ---- plan ------------------------------------------------------------------------------------------

/// Where the environment is rebuilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// A Linux virtual machine (AVF or QEMU): its own kernel, real users, systemd.
    #[serde(rename = "linux-vm")]
    LinuxVm,
    /// A fresh proot guest on this or another headset.
    #[serde(rename = "proot")]
    Proot,
}

impl Target {
    pub fn parse(text: &str) -> Result<Target, String> {
        match text {
            "linux-vm" | "avf" | "qemu" | "vm" => Ok(Target::LinuxVm),
            "proot" => Ok(Target::Proot),
            other => Err(format!("unknown target '{other}' (linux-vm, proot)")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub title: String,
    /// Shell commands to run on the target, or an empty list for a step done by hand.
    pub commands: Vec<String>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub target: Target,
    pub steps: Vec<Step>,
    pub script: String,
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The reconstruction steps for a target. Pure: it reads only the manifest.
pub fn plan(manifest: &Manifest, target: Target) -> Plan {
    let mut steps = Vec::new();
    let vm = target == Target::LinuxVm;
    steps.push(Step {
        title: "Start from a clean system".into(),
        commands: Vec::new(),
        note: if vm {
            format!("Create the VM from a stock {} {} image. Do not copy the proot system tree into it: its file owners are fake and its hard links are symlinks.", manifest.source.guest_os, manifest.source.arch)
        } else {
            "Let SpatialVBox install its pinned root file system (first start, or `guest_reinstall`).".into()
        },
    });
    if !manifest.packages.manual.is_empty() {
        let mut commands = vec!["apt-get update".to_string()];
        // Long lists are split so that a single failing package is easy to find.
        for chunk in manifest.packages.manual.chunks(40) {
            commands.push(format!("DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends {}", chunk.join(" ")));
        }
        steps.push(Step { title: format!("Install the {} packages that were installed by hand", manifest.packages.manual.len()), commands, note: "Dependencies are resolved by the target's own package manager.".into() });
    }
    if !manifest.extras.is_empty() {
        steps.push(Step {
            title: "Provision the components no package owns".into(),
            commands: Vec::new(),
            note: manifest.extras.iter().map(|extra| format!("{}: {}", extra.path, extra.rebuild)).collect::<Vec<_>>().join("\n"),
        });
    }
    if vm && !manifest.userdata.home_users.is_empty() {
        steps.push(Step {
            title: "Create the user accounts".into(),
            commands: manifest.userdata.home_users.iter().map(|user| format!("id {0} >/dev/null 2>&1 || useradd --create-home --shell /bin/bash {0}", quote(user))).collect(),
            note: "The proot guest had no real accounts; the VM does.".into(),
        });
    }
    steps.push(Step {
        title: "Restore /home and /workspace".into(),
        commands: vec![
            format!("echo {}'  '{} | sha256sum -c -", quote(&manifest.userdata.archive_sha256), quote(ARCHIVE_FILE)),
            "mkdir -p /home /workspace".into(),
            format!("tar -xzf {} -C / --no-same-owner", quote(ARCHIVE_FILE)),
        ],
        note: format!("{} files, {} directories, {} symlinks, {} bytes of content.", manifest.userdata.files, manifest.userdata.dirs, manifest.userdata.symlinks, manifest.userdata.content_bytes),
    });
    if vm {
        let mut commands: Vec<String> = manifest.userdata.home_users.iter().map(|user| format!("chown -R {0}:{0} /home/{0}", quote(user))).collect();
        let owner = manifest.userdata.home_users.first().cloned().unwrap_or_else(|| "root".into());
        commands.push(format!("chown -R {0}:{0} /workspace", quote(&owner)));
        steps.push(Step { title: "Give the data its real owners".into(), commands, note: "Owners were not carried: under proot every file belonged to the Android app.".into() });
    }
    let listed: Vec<&Dotfile> = manifest.dotfiles.iter().filter(|dotfile| !dotfile.carried).collect();
    if !listed.is_empty() {
        steps.push(Step {
            title: "Review root's dotfiles".into(),
            commands: Vec::new(),
            note: format!("Not carried (root's home is part of the system): {}. Recreate the ones you need.", listed.iter().map(|dotfile| dotfile.path.as_str()).collect::<Vec<_>>().join(", ")),
        });
    }
    let mut settings = Vec::new();
    let text = |pointer: &str| manifest.settings.pointer(pointer).and_then(|value| value.as_str()).map(str::to_string);
    if let Some(mode) = text("/power/mode") {
        settings.push(format!("svbox ctl '{{\"op\":\"power_set\",\"mode\":\"{mode}\"}}'"));
    }
    if let Some(mode) = text("/net/mode") {
        settings.push(format!("svbox ctl '{{\"op\":\"net_set\",\"mode\":\"{mode}\"}}'"));
    }
    if let Some(resolution) = text("/desktop/resolution") {
        settings.push(format!("svbox ctl '{{\"op\":\"desktop_set\",\"resolution\":\"{resolution}\"}}'"));
    }
    if let Some(tier) = text("/gpu/tier") {
        settings.push(format!("svbox ctl '{{\"op\":\"gpu_set\",\"tier\":\"{tier}\"}}'"));
    }
    if !settings.is_empty() {
        steps.push(Step { title: "Apply the runtime, network and power settings".into(), commands: settings, note: "Run in the SpatialVBox rescue shell of the target (`ssh rescue@...`), not inside the guest.".into() });
    }
    if !manifest.ssh_key_fingerprints.is_empty() {
        steps.push(Step { title: "Authorise your SSH keys again".into(), commands: Vec::new(), note: format!("Keys that were authorised: {}. Add them in the control panel's SSH tab.", manifest.ssh_key_fingerprints.join(", ")) });
    }

    let mut script = String::from("#!/bin/sh\n# Reconstruction plan written by `svbox migrate plan`. Read it before running it.\n");
    script.push_str(&format!("# Source: {} on {} ({}). Target: {}.\n# {}\nset -eu\n", manifest.source.guest_os, manifest.source.backend, manifest.source.arch, if vm { "Linux virtual machine" } else { "proot guest" }, LAW));
    for (number, step) in steps.iter().enumerate() {
        script.push_str(&format!("\n# {}. {}\n", number + 1, step.title));
        for line in step.note.lines() {
            script.push_str(&format!("#    {line}\n"));
        }
        for command in &step.commands {
            // Settings are applied on the host side: keep them as comments in a guest script.
            if command.starts_with("svbox ctl") {
                script.push_str(&format!("# (host) {command}\n"));
            } else {
                script.push_str(command);
                script.push('\n');
            }
        }
    }
    Plan { target, steps, script }
}

// ---- command line ----------------------------------------------------------------------------------

/// `svbox migrate inspect|plan|restore ...`. `export` needs the running daemon (it asks the
/// guest for its package list) and is handled by the caller.
pub fn cli(args: &[String]) -> i32 {
    let print = |value: serde_json::Value| println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
    let option = |name: &str| args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1)).cloned();
    let result: Result<(), String> = match (args.first().map(String::as_str), args.get(1)) {
        (Some("inspect"), Some(bundle)) => inspect(Path::new(bundle)).and_then(|report| {
            print(serde_json::json!(report));
            if report.ok {
                Ok(())
            } else {
                Err(format!("{} problem(s) found", report.problems.len()))
            }
        }),
        (Some("plan"), Some(bundle)) => (|| {
            let manifest = load_manifest(Path::new(bundle))?;
            let target = Target::parse(option("--target").as_deref().unwrap_or("linux-vm"))?;
            let plan = plan(&manifest, target);
            let path = Path::new(bundle).join(PLAN_FILE);
            fs::write(&path, &plan.script).map_err(|e| format!("{}: {e}", path.display()))?;
            print(serde_json::json!({"target": plan.target, "steps": plan.steps, "script": path}));
            Ok(())
        })(),
        (Some("restore"), Some(bundle)) => match option("--into") {
            Some(into) => restore(Path::new(bundle), Path::new(&into)).and_then(|report| {
                print(serde_json::json!(report));
                if report.mismatches.is_empty() {
                    Ok(())
                } else {
                    Err(format!("{} restored file(s) do not match the index", report.mismatches.len()))
                }
            }),
            None => Err("restore needs --into <directory>".into()),
        },
        _ => {
            eprintln!("usage: svbox migrate export  [--out <directory>]            (asks the running core)");
            eprintln!("       svbox migrate inspect <bundle>");
            eprintln!("       svbox migrate plan    <bundle> [--target linux-vm|proot]");
            eprintln!("       svbox migrate restore <bundle> --into <directory>");
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("svbox migrate: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("svbox-migrate-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn facts(dir: &Path) -> SystemFacts {
        SystemFacts {
            source: Source { backend: "proot".into(), guest_os: "Ubuntu 24.04.5 LTS".into(), arch: "aarch64".into(), app_version: "0.1.0-stage3".into(), rootfs_stamp: "sha256 a91d".into() },
            packages: Packages { manager: "apt".into(), manual: vec!["build-essential".into(), "git".into(), "xfce4".into()], installed_count: 512, sources: vec!["URIs: http://ports.ubuntu.com/ubuntu-ports/".into()] },
            extras: vec![Extra { path: "/opt/svbox/turnip".into(), rebuild: "tools/stage2/build-turnip-guest.sh and provision-guest.sh".into() }],
            settings: serde_json::json!({"power": {"mode": "StayAwake"}, "net": {"mode": "Nat"}, "desktop": {"resolution": "2K"}, "gpu": {"tier": "L1"}}),
            ssh_key_fingerprints: vec!["SHA256:abc".into()],
            root_home: Some(dir.join("root")),
        }
    }

    /// A user-data tree with everything a real one has, and a system tree next to it.
    fn build_tree(dir: &Path) -> (PathBuf, PathBuf) {
        let (home, workspace) = (dir.join("home"), dir.join("workspace"));
        fs::create_dir_all(home.join("dev/.config")).unwrap();
        fs::create_dir_all(workspace.join("项目/src")).unwrap();
        fs::create_dir_all(dir.join("root")).unwrap();
        fs::write(dir.join("root/.bashrc"), "export PS1='# '\n").unwrap();
        fs::write(home.join("dev/.bashrc"), "alias ll='ls -l'\n").unwrap();
        fs::write(home.join("dev/.config/settings.json"), "{}").unwrap();
        fs::write(workspace.join("项目/src/主程序.rs"), "fn main() { println!(\"你好\"); }\n").unwrap();
        fs::write(workspace.join("empty"), "").unwrap();
        let big: Vec<u8> = (0..1_300_000u32).map(|n| (n % 251) as u8).collect();
        fs::write(workspace.join("big.bin"), &big).unwrap();
        fs::write(workspace.join("run.sh"), "#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(workspace.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        // A name and a link target longer than the classic tar fields.
        let long = "d".repeat(60);
        fs::create_dir_all(workspace.join(&long).join(&long)).unwrap();
        fs::write(workspace.join(&long).join(&long).join("deep.txt"), "deep").unwrap();
        symlink(format!("{long}/{long}/deep.txt"), workspace.join("deep-link")).unwrap();
        symlink("run.sh", workspace.join("short-link")).unwrap();
        // A hard link as proot stores it: a symlink to a `.l2s.` file holding the content.
        let l2s = dir.join("rootfs/.l2s");
        fs::create_dir_all(&l2s).unwrap();
        fs::write(l2s.join(".l2s.data0001"), "linked content").unwrap();
        symlink(l2s.join(".l2s.data0001"), workspace.join("hardlink-a")).unwrap();
        symlink(l2s.join(".l2s.gone0002"), workspace.join("hardlink-dangling")).unwrap();
        // Runtime state that is not data.
        let fifo = std::ffi::CString::new(workspace.join("pipe").to_string_lossy().as_bytes()).unwrap();
        // SAFETY: creating a FIFO at a path inside the test's own directory.
        unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
        // A read-only directory must restore with its content.
        fs::create_dir_all(workspace.join("readonly")).unwrap();
        fs::write(workspace.join("readonly/file"), "ro").unwrap();
        fs::set_permissions(workspace.join("readonly"), fs::Permissions::from_mode(0o555)).unwrap();
        // The system tree: must never appear in a bundle.
        fs::create_dir_all(dir.join("rootfs/etc")).unwrap();
        fs::write(dir.join("rootfs/etc/passwd"), "root:x:0:0::/root:/bin/bash\n").unwrap();
        (home, workspace)
    }

    fn cleanup(dir: &Path) {
        let _ = fs::set_permissions(dir.join("workspace/readonly"), fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(dir.join("restored/workspace/readonly"), fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn export_inspect_restore_round_trip() {
        let dir = scratch("roundtrip");
        let (home, workspace) = build_tree(&dir);
        let bundle = dir.join("bundle");
        let manifest = export(&home, &workspace, &bundle, &facts(&dir), 1_765_000_000_000).unwrap();

        // The manifest describes the system; the archive holds only the two data roots.
        assert_eq!((manifest.format.as_str(), manifest.version), (FORMAT, 1));
        assert_eq!(manifest.userdata.roots, ["home", "workspace"]);
        assert_eq!(manifest.userdata.home_users, ["dev"]);
        assert_eq!(manifest.packages.manual, ["build-essential", "git", "xfce4"]);
        assert_eq!(manifest.userdata.files, 9, "{:?}", load_index(&bundle).unwrap().iter().map(|e| e.path.clone()).collect::<Vec<_>>());
        assert_eq!(manifest.userdata.symlinks, 2);
        assert_eq!(manifest.userdata.materialized_links, 1);
        let skipped: Vec<(&str, &str)> = manifest.userdata.skipped.iter().map(|skip| (skip.path.as_str(), skip.reason.as_str())).collect();
        assert_eq!(skipped, [("workspace/hardlink-dangling", "emulated hard link without content"), ("workspace/pipe", "named pipe: runtime state, not data")]);
        // Dotfiles: root's are listed only, the user's are carried.
        let dotfiles: Vec<(&str, bool)> = manifest.dotfiles.iter().map(|dotfile| (dotfile.path.as_str(), dotfile.carried)).collect();
        assert_eq!(dotfiles, [("/root/.bashrc", false), ("/home/dev/.bashrc", true)]);
        let index = load_index(&bundle).unwrap();
        assert!(index.iter().all(|entry| lawful_path(&entry.path)));
        assert!(!index.iter().any(|entry| entry.path.contains("passwd") || entry.path.starts_with("root")));
        // The emulated hard link became a regular file with the linked content.
        let link = index.iter().find(|entry| entry.path == "workspace/hardlink-a").unwrap();
        assert_eq!((link.kind.as_str(), link.bytes), ("file", 14));
        assert_eq!(index.iter().find(|entry| entry.path == "workspace/run.sh").unwrap().mode, "755");

        let report = inspect(&bundle).unwrap();
        assert!(report.ok, "{:?}", report.problems);
        assert_eq!((report.files, report.files_verified, report.symlinks, report.manual_packages, report.skipped), (9, 9, 2, 3, 2));
        assert_eq!(report.content_bytes, manifest.userdata.content_bytes);

        // Restore into an empty directory and compare with the source, file by file.
        let restored = restore(&bundle, &dir.join("restored")).unwrap();
        assert_eq!((restored.files, restored.verified, restored.symlinks), (9, 9, 2));
        assert!(restored.mismatches.is_empty());
        for entry in index.iter().filter(|entry| entry.kind == "file" && entry.path != "workspace/hardlink-a") {
            let (source, copy) = (dir.join(&entry.path), dir.join("restored").join(&entry.path));
            assert_eq!(sha256_file(&source).unwrap(), sha256_file(&copy).unwrap(), "{}", entry.path);
        }
        let out = dir.join("restored/workspace");
        assert_eq!(fs::read_to_string(out.join("hardlink-a")).unwrap(), "linked content");
        assert!(!fs::symlink_metadata(out.join("hardlink-a")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_link(out.join("short-link")).unwrap(), Path::new("run.sh"));
        assert_eq!(fs::read_to_string(out.join("deep-link")).unwrap(), "deep");
        assert_eq!(fs::metadata(out.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::metadata(out.join("readonly")).unwrap().permissions().mode() & 0o777, 0o555);
        assert_eq!(fs::read_to_string(out.join("项目/src/主程序.rs")).unwrap(), "fn main() { println!(\"你好\"); }\n");
        assert!(!out.join("pipe").exists() && !dir.join("restored/root").exists() && !dir.join("restored/etc").exists());

        // The system tar agrees with our writer (when one is installed).
        if let Ok(output) = std::process::Command::new("tar").arg("-tzf").arg(bundle.join(ARCHIVE_FILE)).output() {
            if output.status.success() {
                let listing = String::from_utf8_lossy(&output.stdout);
                assert!(listing.lines().any(|line| line == "workspace/big.bin"), "{listing}");
                assert!(listing.lines().any(|line| line.ends_with("/deep.txt") && line.len() > 100));
                assert_eq!(listing.lines().count(), index.len());
            }
        }
        cleanup(&dir);
    }

    #[test]
    fn two_exports_of_the_same_tree_are_identical() {
        let dir = scratch("stable");
        let (home, workspace) = build_tree(&dir);
        let first = export(&home, &workspace, &dir.join("a"), &facts(&dir), 1).unwrap();
        let second = export(&home, &workspace, &dir.join("b"), &facts(&dir), 1).unwrap();
        assert_eq!(first.userdata.index_sha256, second.userdata.index_sha256);
        assert_eq!(first.userdata.archive_sha256, second.userdata.archive_sha256);
        cleanup(&dir);
    }

    #[test]
    fn inspection_catches_tampering_and_law_violations() {
        let dir = scratch("tamper");
        let (home, workspace) = build_tree(&dir);
        let bundle = dir.join("bundle");
        export(&home, &workspace, &bundle, &facts(&dir), 1).unwrap();

        // The archive is replaced by another one: the checksum no longer matches.
        let original = fs::read(bundle.join(ARCHIVE_FILE)).unwrap();
        let mut other = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        write_member(&mut other, "etc/shadow", b'0', 4, 0o600, 0, "").unwrap();
        other.write_all(b"root").unwrap();
        pad(&mut other, 4).unwrap();
        other.write_all(&[0u8; BLOCK * 2]).unwrap();
        fs::write(bundle.join(ARCHIVE_FILE), other.finish().unwrap()).unwrap();
        let report = inspect(&bundle).unwrap();
        assert!(!report.ok);
        assert!(report.problems.iter().any(|problem| problem.contains("SHA-256")));
        assert!(report.problems.iter().any(|problem| problem.contains("'etc/shadow' is outside /home and /workspace")), "{:?}", report.problems);
        assert!(restore(&bundle, &dir.join("restored")).unwrap_err().contains("does not pass inspection"));
        assert!(!dir.join("restored/etc/shadow").exists());
        fs::write(bundle.join(ARCHIVE_FILE), original).unwrap();
        assert!(inspect(&bundle).unwrap().ok);

        // A manifest that claims the system tree as data is refused.
        let mut manifest = load_manifest(&bundle).unwrap();
        manifest.userdata.roots.push("etc".into());
        fs::write(bundle.join(MANIFEST_FILE), serde_json::to_string(&manifest).unwrap()).unwrap();
        assert!(inspect(&bundle).unwrap().problems.iter().any(|problem| problem.contains("only /home and /workspace")));
        // Something that is not a bundle at all.
        fs::write(bundle.join(MANIFEST_FILE), r#"{"format":"docker-image"}"#).unwrap();
        assert!(inspect(&bundle).unwrap_err().contains("not a SpatialVBox migration bundle"));
        cleanup(&dir);
    }

    #[test]
    fn only_paths_below_the_data_roots_are_lawful() {
        for good in ["home", "home/dev/.bashrc", "workspace/a/b", "workspace/dir/"] {
            assert!(lawful_path(good), "{good}");
        }
        for bad in ["", "etc/passwd", "/home/dev", "home/../etc/passwd", "workspace/./x", "homework/x", "root/.bashrc", "../home"] {
            assert!(!lawful_path(bad), "{bad}");
        }
        assert!(is_emulated_hardlink(Path::new("/data/data/app/files/core/guest/ubuntu/rootfs/.l2s/.l2s.file0001")));
        assert!(is_emulated_hardlink(Path::new(".l2s.file0001.0002")));
        assert!(!is_emulated_hardlink(Path::new("../lib/libfoo.so.1")));
    }

    #[test]
    fn the_plan_rebuilds_the_system_and_carries_only_data() {
        let dir = scratch("plan");
        let (home, workspace) = build_tree(&dir);
        let manifest = export(&home, &workspace, &dir.join("bundle"), &facts(&dir), 1).unwrap();
        let vm = plan(&manifest, Target::LinuxVm);
        let titles: Vec<&str> = vm.steps.iter().map(|step| step.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Start from a clean system",
                "Install the 3 packages that were installed by hand",
                "Provision the components no package owns",
                "Create the user accounts",
                "Restore /home and /workspace",
                "Give the data its real owners",
                "Review root's dotfiles",
                "Apply the runtime, network and power settings",
                "Authorise your SSH keys again",
            ]
        );
        assert!(vm.steps[0].note.contains("Do not copy the proot system tree"));
        assert!(vm.script.contains("apt-get install -y --no-install-recommends build-essential git xfce4"));
        assert!(vm.script.contains("tar -xzf 'userdata.tar.gz' -C / --no-same-owner"));
        assert!(vm.script.contains("chown -R 'dev':'dev' /home/'dev'"));
        assert!(vm.script.contains(&manifest.userdata.archive_sha256));
        assert!(vm.script.contains("# (host) svbox ctl '{\"op\":\"net_set\",\"mode\":\"Nat\"}'"));
        assert!(vm.script.contains("/opt/svbox/turnip: tools/stage2/build-turnip-guest.sh"));
        // Nothing in the plan copies a system directory.
        assert!(!vm.script.contains("rootfs") || vm.script.contains("Do not copy"));
        // A proot target has no real accounts to create or chown.
        let proot = plan(&manifest, Target::Proot);
        assert!(!proot.steps.iter().any(|step| step.title.contains("accounts") || step.title.contains("owners")));
        assert_eq!(Target::parse("avf"), Ok(Target::LinuxVm));
        assert!(Target::parse("windows").is_err());
        cleanup(&dir);
    }

    #[test]
    fn the_guest_listing_becomes_packages_and_extras() {
        let listing = "##MANUAL\nbuild-essential\ngit\nlibstdc++6\n$(rm -rf /)\n##COUNT\n  742\n##SOURCES\nURIs: http://ports.ubuntu.com/ubuntu-ports/\nSuites: noble noble-updates\n##EXTRAS\n/opt/svbox/code-server\n/opt/svbox/turnip\n/usr/local/bin/mytool\n/usr/local/lib/svbox\n";
        let (packages, extras) = parse_system_listing(listing);
        assert_eq!(packages.manual, ["build-essential", "git", "libstdc++6"], "anything that is not a package name is dropped");
        assert_eq!((packages.manager.as_str(), packages.installed_count, packages.sources.len()), ("apt", 742, 2));
        assert_eq!(extras.len(), 4);
        assert!(extras[0].rebuild.contains("install-code-server.sh"));
        assert!(extras[1].rebuild.contains("build-turnip-guest.sh"));
        assert!(extras[2].rebuild.contains("by hand"));
        assert!(extras[3].rebuild.contains("nothing to do"));
        assert_eq!(parse_system_listing(""), (Packages { manager: "apt".into(), ..Packages::default() }, Vec::new()));
    }

    #[test]
    fn tar_numbers_and_long_names() {
        let mut field = [0u8; 12];
        octal(&mut field, 0o777);
        assert_eq!(&field, b"00000000777\0");
        assert_eq!(parse_octal(&field), 0o777);
        // 8 GiB does not fit eleven octal digits: base-256.
        octal(&mut field, 8 << 30);
        assert_eq!(field[0], 0x80);
        assert_eq!(parse_octal(&field), 8 << 30);
        let mut archive = Vec::new();
        let name = format!("workspace/{}", "n".repeat(150));
        write_member(&mut archive, &name, b'2', 0, 0o777, 5, &"t".repeat(130)).unwrap();
        let member = read_member(&mut archive.as_slice()).unwrap().unwrap();
        assert_eq!((member.name, member.link.len(), member.kind, member.mtime), (name, 130, b'2', 5));
        // A corrupted header is detected.
        archive[BLOCK * 4 + 3] ^= 0xFF;
        assert!(read_member(&mut archive.as_slice()).is_err());
    }
}
