use std::path::{Path, PathBuf};

use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

use crate::core::log;

#[derive(Debug, Default, Clone)]
pub struct CommandLine {
    pub files: Vec<String>,
    pub show_help: bool,
    pub data_dir_override: Option<PathBuf>,
}

impl CommandLine {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let raw: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
        let mut result = Self::default();
        let mut end_of_options = false;
        let mut i = 0;

        while i < raw.len() {
            let a = raw[i].as_str();
            if a.trim().is_empty() {
                i += 1;
                continue;
            }

            if !end_of_options {
                if a == "--" {
                    end_of_options = true;
                    i += 1;
                    continue;
                }
                if a.eq_ignore_ascii_case("-h") || a == "-?" || a == "/?" {
                    result.show_help = true;
                    i += 1;
                    continue;
                }
                if let Some(rest) = a.strip_prefix("--") {
                    let (name, mut value) = match rest.find('=') {
                        Some(eq) => (&rest[..eq], Some(rest[eq + 1..].to_string())),
                        None => (rest, None),
                    };

                    match name.to_ascii_lowercase().as_str() {
                        "data-dir" => {
                            if value.is_none() && i + 1 < raw.len() {
                                i += 1;
                                value = Some(raw[i].clone());
                            }
                            if let Some(v) = value {
                                let trimmed = v.trim_matches('"');
                                if !trimmed.is_empty() {
                                    result.data_dir_override = Some(PathBuf::from(trimmed));
                                }
                            }
                        }
                        "help" | "h" | "?" => {
                            result.show_help = true;
                        }
                        _ => {}
                    }
                    i += 1;
                    continue;
                }
                if a.starts_with('-') && a.len() > 1 {
                    i += 1;
                    continue;
                }
            }

            let trimmed = a.trim_matches('"');
            let p = Path::new(trimmed);
            if p.exists() {
                let full = std::fs::canonicalize(p)
                    .map(|cp| strip_verbatim_prefix(&cp))
                    .unwrap_or_else(|_| trimmed.to_string());
                result.files.push(full);
            }
            i += 1;
        }

        result
    }

    pub fn print_help() {
        let lines = [
            "Otoha · 音羽 - 本地音乐播放器 (Rust 原生版)",
            "用法: Otoha.exe [选项] [--] [音频文件或文件夹 ...]",
            "  --data-dir <目录>    指定数据目录（覆盖默认便携目录与 OTOHA_DATA_DIR）",
            "  --help, -h, -?       显示本帮助",
        ];

        for line in &lines {
            log::info(line);
        }

        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
        for line in &lines {
            println!("{line}");
        }
    }
}

pub fn strip_verbatim_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}
