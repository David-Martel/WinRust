//! File-only CLI checks for ../src/log.rs. Run the child with redirected streams.
use std::{fs, io::Write, path::{Path, PathBuf}, process::{Command, Output}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("reshell-log-{name}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
    fn path(&self) -> PathBuf { self.0.join("тест log.txt") }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path());
        let _ = fs::remove_file(self.0.join("WinRust/lang.txt"));
        let _ = fs::remove_dir(self.0.join("WinRust"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn run(path: &Path, options: &[&str]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_reshell")).arg("log").arg(path).args(options).output()
}

/// A raw tail followed by filtering would lose the first match. Exercise UTF-8, BOM and CRLF.
#[test]
fn filter_before_tail() -> std::io::Result<()> {
    let d = Fixture::new("filter")?;
    fs::write(d.path(), "\u{feff}旧 hit\r\n🦀 hit\r\nmiss\nhit привет\nmiss")?;
    let out = run(&d.path(), &["--contains", "hit", "--tail", "2"])?;
    assert_eq!(out.status.code(), Some(0), "{:?}", out.stderr);
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout, "🦀 hit\nhit привет\n".as_bytes());
    let all = run(&d.path(), &[])?;
    assert_eq!(all.stdout, "旧 hit\n🦀 hit\nmiss\nhit привет\nmiss\n".as_bytes());
    let none = run(&d.path(), &["--contains", "HIT"])?;
    assert!(none.status.success() && none.stdout.is_empty() && none.stderr.is_empty());
    Ok(())
}

/// Bad flags cannot start the watchdog. Read failures must never return a partial tail.
#[test]
fn fail_closed() -> std::io::Result<()> {
    let d = Fixture::new("errors")?;
    // Only debug binaries read WINRUST_TEST_ROOT. Exercise both help paths without
    // changing the installed language or starting ReShell's no-argument watchdog.
    if cfg!(debug_assertions) {
        let lang = d.0.join("WinRust");
        fs::create_dir(&lang)?;
        let choice = lang.join("lang.txt");
        for (code, word, text) in [
            ("fr", "FICHIER", "TEXTE"), ("ja", "ファイル", "テキスト"), ("en", "FILE", "TEXT"),
            ("ru", "ФАЙЛ", "ТЕКСТ"), ("ar", "ملف", "نص"), ("cs", "SOUBOR", "TEXT"),
            ("de", "DATEI", "TEXT"), ("es", "ARCHIVO", "TEXTO"), ("ko", "파일", "텍스트"),
            ("pl", "PLIK", "TEKST"), ("pt", "ARQUIVO", "TEXTO"), ("tr", "DOSYA", "METİN"),
            ("zh-TW", "檔案", "文字"), ("uk", "ФАЙЛ", "ТЕКСТ"), ("zh-CN", "文件", "文本"),
        ] {
            fs::write(&choice, code)?;
            for verb in ["log", "unknown"] {
                let result = Command::new(env!("CARGO_BIN_EXE_reshell"))
                    .env("WINRUST_TEST_ROOT", &d.0).arg(verb).output()?;
                assert_eq!(result.status.code(), Some(2));
                assert!(result.stdout.is_empty());
                let help = String::from_utf8_lossy(&result.stderr);
                assert!(help.contains(&format!("reshell log {word} [--tail 0..1000] [--contains {text}]")), "{code} {help}");
            }
        }
    }
    for flags in [&["--other"][..], &["--tail"], &["--tail", "1001"], &["--tail", "-1"],
        &["--contains"], &["--tail", "1", "--tail", "2"], &["--contains", "x", "--contains", "y"]] {
        let out = run(&d.path(), flags)?;
        assert_eq!(out.status.code(), Some(2), "{flags:?}");
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("reshell log"));
    }
    for path in [d.path(), d.0.clone()] {
        let out = run(&path, &[])?;
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
    for bytes in [b"first\n\xff".to_vec(), vec![b'a'; 65537]] {
        fs::write(d.path(), bytes)?;
        let out = run(&d.path(), &[])?;
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
    Ok(())
}

/// Accept the documented line boundary and preserve empty lines without splitting UTF-8.
#[test]
fn limits_and_defaults() -> std::io::Result<()> {
    let d = Fixture::new("limits")?;
    fs::write(d.path(), format!("\u{feff}{}\r\n\nend", "é".repeat(32768)))?;
    let out = run(&d.path(), &["--tail", "2"])?;
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(out.stdout, b"\nend\n");
    let zero = run(&d.path(), &["--tail", "0"])?;
    assert!(zero.status.success() && zero.stdout.is_empty());
    fs::write(d.path(), "a\n".repeat(25))?;
    assert_eq!(run(&d.path(), &[])?.stdout, b"a\n".repeat(20));
    for empty_file in ["", "\u{feff}"] {
        fs::write(d.path(), empty_file)?;
        let empty = run(&d.path(), &[])?;
        assert!(empty.status.success() && empty.stdout.is_empty());
    }
    Ok(())
}

/// A deterministic full scan exercises both selective filtering and deque eviction.
#[test]
#[ignore = "synthetic log throughput"]
fn bench_filtered_tail() -> std::io::Result<()> {
    let d = Fixture::new("bench")?;
    let mut file = std::io::BufWriter::new(fs::File::create_new(d.path())?);
    for i in 0..100_000 {
        let kind = if i % 100 == 0 { "warn" } else { "info" };
        writeln!(file, "{i:06} {kind} synthetic event")?;
    }
    drop(file.into_inner()?);
    let out = run(&d.path(), &["--tail", "3", "--contains", "warn"])?;
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(out.stdout, b"099700 warn synthetic event\n099800 warn synthetic event\n099900 warn synthetic event\n");
    let dense = run(&d.path(), &["--tail", "3"])?;
    assert!(dense.status.success() && dense.stderr.is_empty());
    assert_eq!(dense.stdout, b"099997 info synthetic event\n099998 info synthetic event\n099999 info synthetic event\n");
    println!("verified 100000 rows and 3 matching lines in sparse and dense scans");
    Ok(())
}
