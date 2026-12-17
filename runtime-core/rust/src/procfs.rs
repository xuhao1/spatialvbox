//! `/proc` process-tree inspection and the SIGSTOP / SIGCONT freeze engine.
//!
//! An unrooted app cannot use the cgroup freezer, so the guest is frozen with signals. Guest
//! processes run as ptrace tracees of `proot`, which changes how job-control signals behave
//! (measured on PUI 6.3.1, see docs/validation/stage1-report.md):
//!
//! * SIGSTOP sent to tracees alone does **not** freeze them. proot is notified of the stop and
//!   restarts the tracee, because group-stop is not sticky under classic ptrace.
//! * Stopping the tracer first and then the tracees does freeze everything: each tracee parks in
//!   a ptrace stop that only the (stopped) tracer could end.
//!
//! [`freeze`] therefore always stops tracers before tracees, and [`thaw`] continues tracers first
//! and then re-sends SIGCONT until no guest process is left in a job-control stop.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::{Duration, Instant};

/// `comm` of the proot tracer (basename of the executable, at most 15 bytes).
pub const TRACER_COMM: &str = "libproot.so";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
    /// Kernel state letter: R, S, D, T (job-control stop), t (tracing stop), Z, ...
    pub state: char,
    pub comm: String,
    pub rss_kb: u64,
}

/// Parses one `/proc/<pid>/stat` line. `comm` may itself contain spaces and parentheses, so the
/// fields are located relative to the last `)`.
pub fn parse_stat(text: &str, page_kb: u64) -> Option<Proc> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let pid = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state); rss is field 24.
    Some(Proc {
        pid,
        ppid: rest.get(1)?.parse().ok()?,
        pgid: rest.get(2)?.parse().ok()?,
        sid: rest.get(3)?.parse().ok()?,
        state: rest.first()?.chars().next()?,
        comm,
        rss_kb: rest.get(21)?.parse::<u64>().ok()? * page_kb,
    })
}

pub fn page_kb() -> u64 {
    // SAFETY: sysconf has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size > 0 { size as u64 / 1024 } else { 4 }
}

/// All processes of this uid that are visible in `/proc`.
pub fn scan() -> Vec<Proc> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let page = page_kb();
    let mut procs = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else { return procs };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if entry.metadata().map(|meta| meta.uid() != uid).unwrap_or(true) {
            continue;
        }
        if let Some(proc) = fs::read_to_string(entry.path().join("stat")).ok().and_then(|text| parse_stat(&text, page)) {
            procs.push(proc);
        }
    }
    procs
}

pub fn cmdline(pid: i32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| {
            bytes.split(|b| *b == 0).filter(|part| !part.is_empty()).map(|part| String::from_utf8_lossy(part).into_owned()).collect()
        })
        .unwrap_or_default()
}

#[derive(Default)]
pub struct Tree {
    pub procs: HashMap<i32, Proc>,
    children: HashMap<i32, Vec<i32>>,
}

impl Tree {
    pub fn new(procs: Vec<Proc>) -> Self {
        let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
        for proc in &procs {
            children.entry(proc.ppid).or_default().push(proc.pid);
        }
        for list in children.values_mut() {
            list.sort_unstable();
        }
        Tree { procs: procs.into_iter().map(|proc| (proc.pid, proc)).collect(), children }
    }

    pub fn scan() -> Self {
        Tree::new(scan())
    }

    pub fn children(&self, pid: i32) -> &[i32] {
        self.children.get(&pid).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Every descendant of `pid` (not `pid` itself), parents before their children.
    pub fn descendants(&self, pid: i32) -> Vec<i32> {
        let mut out = Vec::new();
        let mut queue = vec![pid];
        let mut seen = HashSet::new();
        while let Some(current) = queue.pop() {
            for child in self.children(current).iter().rev() {
                if seen.insert(*child) {
                    queue.push(*child);
                }
            }
            if current != pid {
                out.push(current);
            }
        }
        out
    }

    /// `pid`, its parent, its grandparent, ... as far as they are visible.
    pub fn ancestry(&self, pid: i32) -> Vec<i32> {
        let mut chain = Vec::new();
        let mut current = pid;
        while let Some(proc) = self.procs.get(&current) {
            if chain.contains(&current) {
                break;
            }
            chain.push(current);
            current = proc.ppid;
        }
        chain
    }
}

/// The guest as seen from the host: proot tracers below `root` and the processes they trace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestSet {
    pub tracers: Vec<i32>,
    pub tracees: Vec<i32>,
}

impl GuestSet {
    pub fn all(&self) -> impl Iterator<Item = i32> + '_ {
        self.tracers.iter().chain(self.tracees.iter()).copied()
    }

    pub fn len(&self) -> usize {
        self.tracers.len() + self.tracees.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn guest_set(tree: &Tree, root: i32) -> GuestSet {
    let mut tracers = Vec::new();
    let mut tracees = Vec::new();
    let mut seen = HashSet::new();
    for pid in tree.descendants(root) {
        if tree.procs[&pid].comm != TRACER_COMM {
            continue;
        }
        if seen.insert(pid) {
            tracers.push(pid);
        }
        for child in tree.descendants(pid) {
            // A nested proot is frozen as a tracee of the outer one.
            if seen.insert(child) {
                tracees.push(child);
            }
        }
    }
    tracers.retain(|pid| !tracees.contains(pid));
    GuestSet { tracers, tracees }
}

fn signal(pid: i32, signal: i32) {
    // SAFETY: kill only takes plain integers; a vanished pid just returns ESRCH.
    unsafe { libc::kill(pid, signal) };
}

fn is_frozen(state: char) -> bool {
    matches!(state, 'T' | 't' | 'Z' | 'X')
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct FreezeReport {
    pub tracers: usize,
    pub tracees: usize,
    pub rounds: u32,
    pub elapsed_us: u64,
    /// Guest processes that were still runnable when the engine gave up (empty on success).
    pub not_frozen: Vec<i32>,
}

/// Stops the whole guest below `root`: tracers first, then tracees, repeated until a scan finds
/// no process that was not signalled (processes forked during the freeze are caught next round).
pub async fn freeze(root: i32) -> FreezeReport {
    let start = Instant::now();
    let mut report = FreezeReport::default();
    let mut signalled: HashSet<i32> = HashSet::new();
    for _ in 0..10 {
        let tree = Tree::scan();
        let set = guest_set(&tree, root);
        let new_tracers: Vec<i32> = set.tracers.iter().copied().filter(|pid| !signalled.contains(pid)).collect();
        let new_tracees: Vec<i32> = set.tracees.iter().copied().filter(|pid| !signalled.contains(pid)).collect();
        report.tracers = set.tracers.len();
        report.tracees = set.tracees.len();
        if new_tracers.is_empty() && new_tracees.is_empty() {
            break;
        }
        report.rounds += 1;
        for pid in &new_tracers {
            signal(*pid, libc::SIGSTOP);
        }
        // A tracer must be stopped before its tracees are signalled, otherwise it restarts them.
        if !new_tracers.is_empty() {
            wait_until(Duration::from_millis(100), || {
                let tree = Tree::scan();
                new_tracers.iter().all(|pid| tree.procs.get(pid).map(|p| is_frozen(p.state)).unwrap_or(true))
            })
            .await;
        }
        for pid in &new_tracees {
            signal(*pid, libc::SIGSTOP);
        }
        signalled.extend(new_tracers);
        signalled.extend(new_tracees);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let mut not_frozen = Vec::new();
    wait_until(Duration::from_millis(500), || {
        let tree = Tree::scan();
        not_frozen = guest_set(&tree, root).all().filter(|pid| !is_frozen(tree.procs[pid].state)).collect();
        not_frozen.is_empty()
    })
    .await;
    report.not_frozen = not_frozen;
    report.elapsed_us = start.elapsed().as_micros() as u64;
    report
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ThawReport {
    pub tracers: usize,
    pub tracees: usize,
    pub rounds: u32,
    /// Time until no guest process was left in a job-control stop.
    pub elapsed_us: u64,
    pub still_stopped: Vec<i32>,
}

/// Resumes the guest: SIGCONT to tracers, then to tracees, repeated until no process is in state
/// `T`. When a tracer wakes up it re-injects the SIGSTOP it was holding for each tracee, so a
/// single SIGCONT per process is not enough in general.
pub async fn thaw(root: i32) -> ThawReport {
    let start = Instant::now();
    let mut report = ThawReport::default();
    for _ in 0..100 {
        let tree = Tree::scan();
        let set = guest_set(&tree, root);
        report.tracers = set.tracers.len();
        report.tracees = set.tracees.len();
        report.rounds += 1;
        for pid in &set.tracers {
            signal(*pid, libc::SIGCONT);
        }
        for pid in &set.tracees {
            signal(*pid, libc::SIGCONT);
        }
        tokio::time::sleep(Duration::from_millis(if report.rounds < 5 { 1 } else { 5 })).await;
        let tree = Tree::scan();
        report.still_stopped =
            guest_set(&tree, root).all().filter(|pid| tree.procs[pid].state == 'T').collect();
        if report.still_stopped.is_empty() {
            break;
        }
    }
    report.elapsed_us = start.elapsed().as_micros() as u64;
    report
}

async fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Terminates every process in `pids`: SIGTERM, a short wait, then SIGKILL for the survivors.
pub async fn terminate(pids: &[i32]) {
    terminate_timeout(pids, Duration::from_millis(1_500)).await;
}

/// Like [`terminate`], with a caller-chosen grace window between SIGTERM and SIGKILL (used by
/// Game Mode so Wine/`wineserver` can flush registry and save state cleanly before exit).
pub async fn terminate_timeout(pids: &[i32], grace: Duration) {
    for pid in pids {
        signal(*pid, libc::SIGCONT);
        signal(*pid, libc::SIGTERM);
    }
    let gone = wait_until(grace, || {
        pids.iter().all(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists())
    })
    .await;
    if !gone {
        for pid in pids {
            signal(*pid, libc::SIGKILL);
        }
    }
}

/// Proportional set size from `/proc/<pid>/smaps_rollup`, in kB.
pub fn parse_pss_kb(smaps_rollup: &str) -> Option<u64> {
    smaps_rollup
        .lines()
        .find_map(|line| line.strip_prefix("Pss:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

pub fn pss_kb(pid: i32) -> Option<u64> {
    parse_pss_kb(&fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?)
}

pub fn parse_meminfo_kb(meminfo: &str, key: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix(':')))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

pub fn mem_available_kb() -> Option<u64> {
    parse_meminfo_kb(&fs::read_to_string("/proc/meminfo").ok()?, "MemAvailable")
}

/// cpuset cgroup and allowed CPU list of a process, e.g. (`/foreground`, `0-3`).
pub fn cpuset(pid: i32) -> (String, String) {
    let group = fs::read_to_string(format!("/proc/{pid}/cpuset")).map(|s| s.trim().to_string()).unwrap_or_default();
    let cpus = fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| parse_status_field(&status, "Cpus_allowed_list"))
        .unwrap_or_default();
    (group, cpus)
}

pub fn parse_status_field(status: &str, key: &str) -> Option<String> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix(':')))
        .map(|value| value.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: i32, ppid: i32, comm: &str, state: char) -> Proc {
        Proc { pid, ppid, pgid: pid, sid: pid, state, comm: comm.into(), rss_kb: 0 }
    }

    #[test]
    fn parses_stat_lines() {
        let line = "20954 (libproot-loader) S 20951 20951 20560 34816 20951 4194304 120 0 0 0 1 2 0 0 20 0 1 0 5012345 2265088 310 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 2 0 0 0 0 0";
        let parsed = parse_stat(line, 4).unwrap();
        assert_eq!(parsed.pid, 20954);
        assert_eq!(parsed.ppid, 20951);
        assert_eq!(parsed.pgid, 20951);
        assert_eq!(parsed.sid, 20560);
        assert_eq!(parsed.state, 'S');
        assert_eq!(parsed.comm, "libproot-loader");
        assert_eq!(parsed.rss_kb, 310 * 4);
    }

    #[test]
    fn parses_comm_with_spaces_and_parentheses() {
        let line = "77 (tmux: server (1)) t 1 77 77 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 100 1000 25 1 1 1 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0";
        let parsed = parse_stat(line, 4).unwrap();
        assert_eq!(parsed.comm, "tmux: server (1)");
        assert_eq!(parsed.state, 't');
        assert_eq!(parsed.ppid, 1);
        assert_eq!(parsed.rss_kb, 100);
    }

    #[test]
    fn rejects_truncated_stat() {
        assert!(parse_stat("12 (sh) S 1 12", 4).is_none());
        assert!(parse_stat("garbage", 4).is_none());
    }

    /// core(10) -> sshd(20) -> session(21) -> session(22) -> proot(30) -> bash(31) -> make(32)
    ///          -> proot(40) -> agent(41)
    ///          -> busybox rescue shell (50)
    fn sample_tree() -> Tree {
        Tree::new(vec![
            proc(10, 1, "libspatialvbox_", 'S'),
            proc(20, 10, "libsshd.so", 'S'),
            proc(21, 20, "libsshd-session", 'S'),
            proc(22, 21, "libsshd-session", 'S'),
            proc(30, 22, TRACER_COMM, 'S'),
            proc(31, 30, "libproot-loader", 'S'),
            proc(32, 31, "libproot-loader", 'R'),
            proc(40, 10, TRACER_COMM, 'S'),
            proc(41, 40, "libproot-loader", 'S'),
            proc(50, 10, "libbusybox.so", 'S'),
            proc(99, 1, "unrelated", 'S'),
        ])
    }

    #[test]
    fn descendants_list_parents_before_children() {
        let tree = sample_tree();
        assert_eq!(tree.descendants(10), vec![20, 21, 22, 30, 31, 32, 40, 41, 50]);
        assert_eq!(tree.descendants(30), vec![31, 32]);
        assert!(tree.descendants(32).is_empty());
        assert!(tree.descendants(12345).is_empty());
    }

    #[test]
    fn ancestry_walks_up_to_the_first_invisible_parent() {
        let tree = sample_tree();
        assert_eq!(tree.ancestry(32), vec![32, 31, 30, 22, 21, 20, 10]);
        assert_eq!(tree.ancestry(7), Vec::<i32>::new());
    }

    #[test]
    fn guest_set_contains_tracers_and_their_tracees_only() {
        let tree = sample_tree();
        let set = guest_set(&tree, 10);
        assert_eq!(set.tracers, vec![30, 40]);
        assert_eq!(set.tracees, vec![31, 32, 41]);
        // sshd, its sessions and the rescue shell are host processes and stay running.
        for host in [10, 20, 21, 22, 50, 99] {
            assert!(!set.all().any(|pid| pid == host));
        }
    }

    #[test]
    fn nested_tracer_counts_as_a_tracee_of_the_outer_one() {
        let tree = Tree::new(vec![
            proc(10, 1, "core", 'S'),
            proc(30, 10, TRACER_COMM, 'S'),
            proc(31, 30, "libproot-loader", 'S'),
            proc(33, 31, TRACER_COMM, 'S'),
            proc(34, 33, "libproot-loader", 'S'),
        ]);
        let set = guest_set(&tree, 10);
        assert_eq!(set.tracers, vec![30]);
        assert_eq!(set.tracees, vec![31, 33, 34]);
    }

    #[test]
    fn guest_set_ignores_tracers_outside_the_root() {
        let tree = Tree::new(vec![proc(10, 1, "core", 'S'), proc(70, 1, TRACER_COMM, 'S'), proc(71, 70, "x", 'S')]);
        assert!(guest_set(&tree, 10).is_empty());
    }

    #[test]
    fn frozen_states() {
        assert!(is_frozen('T') && is_frozen('t') && is_frozen('Z'));
        assert!(!is_frozen('R') && !is_frozen('S') && !is_frozen('D'));
    }

    #[test]
    fn parses_memory_files() {
        let rollup = "55d0-7ffe ---p 00000000 00:00 0 [rollup]\nRss:              123456 kB\nPss:               65432 kB\nPss_Dirty:          1000 kB\n";
        assert_eq!(parse_pss_kb(rollup), Some(65432));
        assert_eq!(parse_pss_kb("Rss: 1 kB\n"), None);
        let meminfo = "MemTotal:       15771824 kB\nMemFree:          301234 kB\nMemAvailable:    3145728 kB\n";
        assert_eq!(parse_meminfo_kb(meminfo, "MemAvailable"), Some(3145728));
        assert_eq!(parse_meminfo_kb(meminfo, "MemTotal"), Some(15771824));
        assert_eq!(parse_meminfo_kb(meminfo, "Mem"), None);
    }

    #[test]
    fn parses_status_fields() {
        let status = "Name:\tsh\nCpus_allowed:\t0f\nCpus_allowed_list:\t0-3\n";
        assert_eq!(parse_status_field(status, "Cpus_allowed_list").as_deref(), Some("0-3"));
        assert_eq!(parse_status_field(status, "Cpus_allowed").as_deref(), Some("0f"));
        assert_eq!(parse_status_field(status, "Missing"), None);
    }
}
