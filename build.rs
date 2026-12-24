// Embeds the application manifest. It matters: a layered *child* window (our strip
// lives inside the taskbar window) only works when the manifest declares Windows 8+
// support, and per-monitor-v2 DPI awareness keeps the graphs sharp on scaled screens.
use embed_manifest::manifest::{DpiAwareness, SupportedOS};
use embed_manifest::{embed_manifest, new_manifest};
use std::fmt::Write as _;

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(
            new_manifest("Barograph")
                .supported_os(SupportedOS::Windows7..=SupportedOS::Windows10)
                .dpi_awareness(DpiAwareness::PerMonitorV2),
        )
        .expect("unable to embed manifest");
    }
    // The release workflows set the version; only their builds update themselves.
    let given = std::env::var("APP_VERSION").ok();
    let version = given.clone().unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap());
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        icon_and_version(&version);
    }
    println!("cargo:rustc-env=APP_OFFICIAL={}", if given.is_some() { "yes" } else { "no" });
    println!("cargo:rustc-env=APP_VERSION={version}");
    println!("cargo:rerun-if-env-changed=APP_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=lang");
    println!("cargo:rerun-if-changed=res/barograph.ico");
    languages();
}

/// What Explorer and Task Manager show for the exe.
fn icon_and_version(version: &str) {
    // 0.4.3-dev.12 is 0.4.3.12 in the numeric fields.
    let mut parts = version.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<u16>().ok());
    let numeric = (0..4).fold(0u64, |v, _| v << 16 | u64::from(parts.next().unwrap_or(0)));
    winresource::WindowsResource::new()
        .set_icon("res/barograph.ico")
        .set("ProductName", "Barograph")
        .set("FileDescription", "Barograph")
        .set("CompanyName", "Tsprnay")
        .set("LegalCopyright", "Copyright (c) 2026 Tsprnay, GPL-3.0-or-later")
        .set("OriginalFilename", "Barograph.exe")
        .set("FileVersion", version)
        .set("ProductVersion", version)
        .set_version_info(winresource::VersionInfo::FILEVERSION, numeric)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, numeric)
        .compile()
        .expect("unable to embed the icon");
}

/// lang/*.json into tables in the exe. en.json defines the keys and fills missing ones.
fn languages() {
    let mut files: Vec<(String, Lang)> = std::fs::read_dir("lang")
        .expect("no lang folder")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            println!("cargo:rerun-if-changed={}", p.display());
            let code = p.file_stem().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            let lang = Lang::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            (code, lang)
        })
        .collect();
    files.sort_by(|a, b| (a.0 != "en", &a.0).cmp(&(b.0 != "en", &b.0)));
    assert!(files.first().is_some_and(|f| f.0 == "en"), "lang/en.json is missing");
    let keys: Vec<String> = files[0].1.strings.iter().map(|(k, _)| k.clone()).collect();

    let mut out = String::new();
    writeln!(out, "pub const COUNT: usize = {};", keys.len()).unwrap();
    out += "/// Keys of the strings, as in lang/en.json.\n#[allow(dead_code)]\npub mod t {\n";
    for (i, k) in keys.iter().enumerate() {
        writeln!(out, "    pub const {}: usize = {i};", k.to_uppercase()).unwrap();
    }
    out += "}\n\npub static LANGS: &[Lang] = &[\n";
    for (code, lang) in &files {
        for (k, _) in &lang.strings {
            assert!(keys.contains(k), "lang/{code}.json: unknown key \"{k}\"");
        }
        writeln!(out, "    Lang {{ code: {code:?}, name: {:?}, text: [", lang.name).unwrap();
        for (k, english) in &files[0].1.strings {
            let text = match lang.strings.iter().find(|(key, _)| key == k) {
                Some((_, t)) => {
                    let holes = |s: &str| s.matches("{}").count();
                    assert_eq!(holes(t), holes(english), "lang/{code}.json: \"{k}\" needs {} {{}}", holes(english));
                    t
                }
                None => {
                    println!("cargo:warning=lang/{code}.json has no \"{k}\", English is used");
                    english
                }
            };
            writeln!(out, "        {text:?},").unwrap();
        }
        out += "    ] },\n";
    }
    out += "];\n";
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("lang.rs");
    std::fs::write(path, out).unwrap();
}

struct Lang {
    name: String,
    strings: Vec<(String, String)>,
}

impl Lang {
    fn parse(text: &str) -> Result<Lang, String> {
        let mut p = Json { s: text.trim_start_matches('\u{feff}').as_bytes(), i: 0 };
        let Value::Object(top) = p.value()? else { return Err("expected an object".into()) };
        p.space();
        if p.i != p.s.len() {
            return Err(p.error("text after the end"));
        }
        let (mut name, mut strings) = (None, None);
        for (k, v) in top {
            match (k.as_str(), v) {
                ("name", Value::Text(t)) => name = Some(t),
                ("strings", Value::Object(o)) => {
                    let mut list = Vec::new();
                    for (k, v) in o {
                        let Value::Text(t) = v else { return Err(format!("\"{k}\" is not text")) };
                        if list.iter().any(|(key, _)| *key == k) {
                            return Err(format!("\"{k}\" is there twice"));
                        }
                        list.push((k, t));
                    }
                    strings = Some(list);
                }
                (k, _) => return Err(format!("unexpected \"{k}\"")),
            }
        }
        Ok(Lang { name: name.ok_or("no \"name\"")?, strings: strings.ok_or("no \"strings\"")? })
    }
}

enum Value {
    Text(String),
    Object(Vec<(String, Value)>),
}

struct Json<'a> {
    s: &'a [u8],
    i: usize,
}

impl Json<'_> {
    fn error(&self, what: &str) -> String {
        let line = self.s[..self.i.min(self.s.len())].iter().filter(|c| **c == b'\n').count() + 1;
        format!("line {line}: {what}")
    }

    fn space(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.space();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            Err(self.error(&format!("expected '{}'", c as char)))
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        self.space();
        match self.s.get(self.i) {
            Some(b'"') => Ok(Value::Text(self.string()?)),
            Some(b'{') => self.object(),
            _ => Err(self.error("expected text or an object")),
        }
    }

    fn object(&mut self) -> Result<Value, String> {
        self.eat(b'{')?;
        let mut items = Vec::new();
        self.space();
        if self.s.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(Value::Object(items));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.eat(b':')?;
            items.push((key, self.value()?));
            self.space();
            match self.s.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Value::Object(items));
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let mut out = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err(self.error("unfinished text")) };
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| self.error("not UTF-8")),
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err(self.error("unfinished text")) };
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'n' => '\n',
                        b't' => '\t',
                        b'u' => {
                            let hex = |p: &mut Self| -> Result<u32, String> {
                                let h = p.s.get(p.i..p.i + 4).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u32::from_str_radix(h, 16).ok());
                                p.i += 4;
                                h.ok_or_else(|| p.error("bad \\u"))
                            };
                            let mut u = hex(self)?;
                            if (0xD800..0xDC00).contains(&u) && self.s.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                u = 0x10000 + ((u - 0xD800) << 10) + (hex(self)? - 0xDC00);
                            }
                            char::from_u32(u).ok_or_else(|| self.error("bad \\u"))?
                        }
                        _ => return Err(self.error("unknown escape")),
                    };
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                b'\n' => return Err(self.error("line break inside text, write \\n")),
                _ => out.push(c),
            }
        }
    }
}
