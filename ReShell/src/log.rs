//! A bounded tail of matching lines from a UTF-8 file. See ../ROADMAP.md.
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
};

const MAX_LINE: usize = 64 * 1024;
const MAX_TAIL: usize = 1000;

struct Options<'a> {
    tail: usize,
    contains: &'a str,
}

fn parse(mut args: &[String]) -> Option<Options<'_>> {
    let (mut tail, mut contains) = (None, None);
    while let [flag, value, rest @ ..] = args {
        match flag.as_str() {
            "--tail" if tail.is_none() => tail = Some(value.parse::<usize>().ok().filter(|n| *n <= MAX_TAIL)?),
            "--contains" if contains.is_none() => contains = Some(value.as_str()),
            _ => return None,
        }
        args = rest;
    }
    args.is_empty().then(|| Options { tail: tail.unwrap_or(20), contains: contains.unwrap_or("") })
}

/// Validate every row before emitting any matches. Never allocate an entire unterminated log.
fn filter(mut input: impl BufRead, opts: Options<'_>, mut out: impl Write) -> io::Result<()> {
    let mut matches = VecDeque::with_capacity(opts.tail);
    let mut line = String::new();
    let mut first = true;
    loop {
        line.clear();
        // Allow a leading BOM, CRLF and one excess byte to detect overflow.
        if input.by_ref().take((MAX_LINE + 6) as u64).read_line(&mut line)? == 0 { break; }
        if first && line.starts_with('\u{feff}') {
            line.drain(..3);
            if line.is_empty() { break; }
        }
        first = false;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') { line.pop(); }
        }
        if line.len() > MAX_LINE { return Err(io::ErrorKind::InvalidData.into()); }
        if opts.tail != 0 && line.contains(opts.contains) {
            // Recycle the oldest buffer, including on dense and unfiltered tails.
            let spare = if matches.len() == opts.tail { matches.pop_front().unwrap_or_default() } else { String::new() };
            matches.push_back(std::mem::replace(&mut line, spare));
        }
    }
    for text in matches { writeln!(out, "{text}")?; }
    out.flush()
}

fn read(path: &Path, opts: Options<'_>) -> io::Result<()> {
    if !std::fs::metadata(path)?.is_file() { return Err(io::ErrorKind::InvalidInput.into()); }
    let file = File::open(path)?;
    let info = file.metadata()?;
    if !info.is_file() { return Err(io::ErrorKind::InvalidInput.into()); }
    // Capture the initial length so an active writer cannot extend a one-shot read indefinitely.
    filter(BufReader::new(file.take(info.len())), opts, io::BufWriter::new(io::stdout().lock()))
}

pub(super) fn usage() -> &'static str {
    winrust_common::t!(
        "reshell log ФАЙЛ [--tail 0..1000] [--contains ТЕКСТ]",
        "reshell log FILE [--tail 0..1000] [--contains TEXT]",
        ar: "reshell log ملف [--tail 0..1000] [--contains نص]",
        cs: "reshell log SOUBOR [--tail 0..1000] [--contains TEXT]",
        de: "reshell log DATEI [--tail 0..1000] [--contains TEXT]",
        es: "reshell log ARCHIVO [--tail 0..1000] [--contains TEXTO]",
        fr: "reshell log FICHIER [--tail 0..1000] [--contains TEXTE]",
        ja: "reshell log ファイル [--tail 0..1000] [--contains テキスト]",
        ko: "reshell log 파일 [--tail 0..1000] [--contains 텍스트]",
        pl: "reshell log PLIK [--tail 0..1000] [--contains TEKST]",
        pt: "reshell log ARQUIVO [--tail 0..1000] [--contains TEXTO]",
        tr: "reshell log DOSYA [--tail 0..1000] [--contains METİN]",
        tw: "reshell log 檔案 [--tail 0..1000] [--contains 文字]",
        uk: "reshell log ФАЙЛ [--tail 0..1000] [--contains ТЕКСТ]",
        zh: "reshell log 文件 [--tail 0..1000] [--contains 文本]",
    )
}

pub(super) fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let path = args.next();
    let flags = args.map(|s| s.into_string().ok()).collect::<Option<Vec<_>>>();
    let (Some(path), Some(opts)) = (path, flags.as_deref().and_then(parse)) else {
        let _ = writeln!(io::stderr().lock(), "{}", usage());
        return 2;
    };
    match read(Path::new(&path), opts) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "reshell log: {e}");
            1
        }
    }
}
