// Minimal JSON writer for probe results. Probes return one JSON document per call so the Kotlin
// side can both render it and persist it verbatim as evidence.
#pragma once

#include <cinttypes>
#include <cstdio>
#include <string>
#include <vector>

class JsonWriter {
public:
    JsonWriter& BeginObject(const char* key = nullptr) { return Open(key, '{'); }
    JsonWriter& EndObject() { return Close('}'); }
    JsonWriter& BeginArray(const char* key = nullptr) { return Open(key, '['); }
    JsonWriter& EndArray() { return Close(']'); }

    JsonWriter& Field(const char* key, const char* value) { Key(key); Quote(value ? value : ""); return *this; }
    JsonWriter& Field(const char* key, const std::string& value) { return Field(key, value.c_str()); }
    JsonWriter& Field(const char* key, bool value) { Key(key); out_ += value ? "true" : "false"; return *this; }
    JsonWriter& Field(const char* key, int value) { return Field(key, static_cast<int64_t>(value)); }
    JsonWriter& Field(const char* key, unsigned value) { return Field(key, static_cast<uint64_t>(value)); }
    // On LP64 Android int64_t is `long`; these cover the distinct `long long` types.
    JsonWriter& Field(const char* key, long long value) { return Field(key, static_cast<int64_t>(value)); }
    JsonWriter& Field(const char* key, unsigned long long value) { return Field(key, static_cast<uint64_t>(value)); }
    JsonWriter& Field(const char* key, int64_t value) {
        Key(key);
        char buf[32];
        snprintf(buf, sizeof(buf), "%" PRId64, value);
        out_ += buf;
        return *this;
    }
    JsonWriter& Field(const char* key, uint64_t value) {
        Key(key);
        char buf[32];
        snprintf(buf, sizeof(buf), "%" PRIu64, value);
        out_ += buf;
        return *this;
    }
    JsonWriter& Field(const char* key, double value) {
        Key(key);
        char buf[48];
        snprintf(buf, sizeof(buf), "%.4f", value);
        out_ += buf;
        return *this;
    }
    JsonWriter& Hex(const char* key, uint64_t value) {
        char buf[32];
        snprintf(buf, sizeof(buf), "0x%" PRIx64, value);
        return Field(key, buf);
    }
    JsonWriter& Value(const char* value) { Separate(); Quote(value); return *this; }
    JsonWriter& Value(const std::string& value) { return Value(value.c_str()); }

    const std::string& str() const { return out_; }

private:
    JsonWriter& Open(const char* key, char bracket) {
        if (key) Key(key); else Separate();
        out_ += bracket;
        first_.push_back(true);
        return *this;
    }
    JsonWriter& Close(char bracket) {
        out_ += bracket;
        first_.pop_back();
        return *this;
    }
    void Separate() {
        if (first_.empty()) return;
        if (!first_.back()) out_ += ',';
        first_.back() = false;
    }
    void Key(const char* key) {
        Separate();
        Quote(key);
        out_ += ':';
    }
    void Quote(const char* s) {
        out_ += '"';
        for (; *s; ++s) {
            const unsigned char c = static_cast<unsigned char>(*s);
            if (c == '"' || c == '\\') { out_ += '\\'; out_ += static_cast<char>(c); }
            else if (c == '\n') out_ += "\\n";
            else if (c < 0x20) { char buf[8]; snprintf(buf, sizeof(buf), "\\u%04x", c); out_ += buf; }
            else out_ += static_cast<char>(c);
        }
        out_ += '"';
    }

    std::string out_;
    std::vector<bool> first_;
};
