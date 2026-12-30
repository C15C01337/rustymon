//! Compile a bounded ruleset once. Image matching is off the per-sample path.
//! Each bit in a profile corresponds to a position in Policy::checks.
use crate::{
    filter::Filter,
    model::{Finding, Platform, Process, clean},
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    path::Path,
};

const MAX_FILE: u64 = 256 * 1024;
const MAX_CUSTOM: usize = 32;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    disable: Vec<String>,
    #[serde(default)]
    allow: Vec<Exception>,
    #[serde(default)]
    rules: Vec<Custom>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exception {
    rule: String,
    image: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Custom {
    id: String,
    score: u8,
    reason: String,
    #[serde(default)]
    when: String,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default)]
    images: Vec<String>,
    #[serde(default = "once")]
    consecutive: u16,
}

fn once() -> u16 {
    1
}

#[derive(Debug)]
pub struct Check {
    pub finding: Finding,
    pub consecutive: u16,
    probe: Probe,
    allow: Vec<String>,
}

#[derive(Debug)]
enum Probe {
    Temp,
    Shared,
    Anonymous,
    Removed,
    KernelName,
    SystemName,
    AppShell,
    Custom {
        filter: Filter,
        names: Vec<String>,
        parents: Vec<String>,
        images: Vec<String>,
    },
}

fn builtins() -> Vec<Check> {
    use Probe::*;
    let rule = |id: &str, score, reason: &str, probe| Check {
        finding: Finding {
            rule: id.into(),
            score,
            reason: reason.into(),
        },
        consecutive: 1,
        probe,
        allow: Vec::new(),
    };
    vec![
        rule(
            "temp-image",
            30,
            "Executable runs from a temporary directory",
            Temp,
        ),
        rule(
            "shm-image",
            65,
            "Executable runs from shared memory storage",
            Shared,
        ),
        rule(
            "memfd-image",
            75,
            "Executable uses an anonymous memfd file",
            Anonymous,
        ),
        rule(
            "deleted-image",
            25,
            "Executable is marked deleted while still running",
            Removed,
        ),
        rule(
            "kernel-name",
            70,
            "A user executable has a kernel worker name",
            KernelName,
        ),
        rule(
            "system-name",
            80,
            "Windows system name outside its expected directory",
            SystemName,
        ),
        rule(
            "app-shell",
            55,
            "A browser or document viewer directly started a shell",
            AppShell,
        ),
    ]
}

#[derive(Debug)]
pub struct Policy {
    pub checks: Vec<Check>,
    platform: Platform,
    windows_root: Option<String>,
}

#[derive(Default, Clone, Copy)]
pub struct Profile {
    pub available: bool,
    pub direct: u64,
    pub dynamic: u64,
}

impl Policy {
    pub fn load(path: Option<&Path>) -> io::Result<Self> {
        let invalid = |s: String| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid rules file ({s})"),
            )
        };
        let config = if let Some(path) = path {
            let mut bytes = Vec::new();
            File::open(path)?
                .take(MAX_FILE + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_FILE {
                return Err(invalid("maximum size is 256 KiB".into()));
            }
            serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?
        } else {
            Config::default()
        };
        #[cfg(windows)]
        let root = crate::platform::windows_root();
        #[cfg(not(windows))]
        let root = None;
        Self::compile(config, Platform::NATIVE, root).map_err(invalid)
    }

    #[cfg(test)]
    pub fn test(text: &str, platform: Platform) -> Result<Self, String> {
        let config = serde_json::from_str(text).map_err(|e| e.to_string())?;
        Self::compile(config, platform, Some(r"C:\Windows".to_string()))
    }

    fn compile(config: Config, platform: Platform, root: Option<String>) -> Result<Self, String> {
        let mut checks = builtins();
        let mut ids = checks
            .iter()
            .map(|c| c.finding.rule.to_string())
            .collect::<HashSet<_>>();
        let mut disabled = HashSet::new();
        for id in config.disable {
            if !ids.contains(&id) || !disabled.insert(id.clone()) {
                return Err(format!("unknown or repeated built-in rule '{id}'"));
            }
        }
        if config.rules.len() > MAX_CUSTOM {
            return Err(format!("maximum of {MAX_CUSTOM} custom rules"));
        }
        for rule in config.rules {
            let id = rule.id;
            if id.is_empty()
                || id.len() > 40
                || !id.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'.')
                })
                || !ids.insert(id.clone())
            {
                return Err(format!("invalid or duplicate rule ID '{id}'"));
            }
            if !(1..=100).contains(&rule.score) || !(1..=600).contains(&rule.consecutive) {
                return Err(format!("'{id}' needs score 1–100 and consecutive 1–600"));
            }
            if !valid_text(&rule.reason, 160) {
                return Err(format!(
                    "'{id}' needs a printable reason of 1–160 characters"
                ));
            }
            let filter = Filter::condition(&rule.when).map_err(|why| format!("'{id}' {why}"))?;
            if filter.is_empty()
                && rule.names.is_empty()
                && rule.parents.is_empty()
                && rule.images.is_empty()
            {
                return Err(format!("'{id}' has no condition"));
            }
            if rule
                .names
                .iter()
                .chain(&rule.parents)
                .any(|s| !valid_text(s, 256))
                || rule.images.iter().any(|s| !absolute_image(s))
            {
                return Err(format!(
                    "'{id}' requires printable names and absolute image paths"
                ));
            }
            checks.push(Check {
                finding: Finding {
                    rule: id.into(),
                    score: rule.score,
                    reason: rule.reason.into(),
                },
                consecutive: rule.consecutive,
                probe: Probe::Custom {
                    filter,
                    names: rule.names,
                    parents: rule.parents,
                    images: rule.images,
                },
                allow: Vec::new(),
            });
        }
        for exception in config.allow {
            let Some(check) = checks.iter_mut().find(|c| c.finding.rule == exception.rule) else {
                return Err(format!("unknown exception rule '{}'", exception.rule));
            };
            if !absolute_image(&exception.image) {
                return Err("exceptions require exact absolute image paths".into());
            }
            check.allow.push(exception.image);
        }
        checks.retain(|c| {
            !disabled.contains(c.finding.rule.as_str())
                && match c.probe {
                    Probe::Shared | Probe::Anonymous | Probe::Removed | Probe::KernelName => {
                        platform == Platform::Linux
                    }
                    Probe::SystemName => platform == Platform::Windows && root.is_some(),
                    _ => true,
                }
        });
        debug_assert!(checks.len() <= u64::BITS as usize);
        Ok(Self {
            checks,
            platform,
            windows_root: root,
        })
    }

    pub fn profile(&self, name: &str, image: Option<&str>) -> Profile {
        let mut profile = Profile {
            available: image.is_some(),
            ..Profile::default()
        };
        let win = self.platform == Platform::Windows;
        let same_path = |path: &String| {
            image.is_some_and(|actual| {
                if win {
                    actual.eq_ignore_ascii_case(path)
                } else {
                    actual == path
                }
            })
        };
        let path = image.unwrap_or_default();
        for (i, check) in self.checks.iter().enumerate() {
            if check.allow.iter().any(same_path) {
                continue;
            }
            let bit = 1_u64 << i;
            let direct = match &check.probe {
                Probe::Temp if win => path
                    .split('\\')
                    .any(|part| part.eq_ignore_ascii_case("temp")),
                Probe::Temp => path.starts_with("/tmp/") || path.starts_with("/var/tmp/"),
                Probe::Shared => path.starts_with("/dev/shm/") || path.starts_with("/run/shm/"),
                Probe::Anonymous => path.starts_with("/memfd:"),
                // A memfd usually has this suffix as well. Score it only once.
                Probe::Removed => !path.starts_with("/memfd:") && path.ends_with(" (deleted)"),
                Probe::KernelName => path.starts_with('/') && kernel_name(name),
                Probe::SystemName => self
                    .windows_root
                    .as_deref()
                    .is_some_and(|root| system_name(path, root)),
                Probe::AppShell => {
                    if is_shell(name) {
                        profile.dynamic |= bit;
                    }
                    false
                }
                Probe::Custom { names, images, .. } => {
                    if (names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(name)))
                        && (images.is_empty() || images.iter().any(same_path))
                    {
                        profile.dynamic |= bit;
                    }
                    false
                }
            };
            if direct {
                profile.direct |= bit;
            }
        }
        profile
    }
}

fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && clean(s) == s
}

fn absolute_image(s: &str) -> bool {
    valid_text(s, 32768)
        && !s.contains(['*', '?'])
        && (s.starts_with('/')
            || s.starts_with(r"\\")
            || (s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes().get(1..3) == Some(b":\\")))
}

fn kernel_name(name: &str) -> bool {
    let s = name
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(name);
    matches!(
        s,
        "kthreadd" | "kswapd0" | "ksoftirqd" | "kworker" | "khugepaged"
    ) || ["kworker/", "ksoftirqd/", "migration/", "watchdog/"]
        .iter()
        .any(|prefix| s.starts_with(prefix))
}

fn system_name(path: &str, root: &str) -> bool {
    let Some((dir, name)) = path.rsplit_once('\\') else {
        return false;
    };
    if ![
        "lsass.exe",
        "csrss.exe",
        "services.exe",
        "svchost.exe",
        "winlogon.exe",
        "wininit.exe",
        "smss.exe",
    ]
    .iter()
    .any(|n| name.eq_ignore_ascii_case(n))
    {
        return false;
    }
    let Some((base, subdir)) = dir.rsplit_once('\\') else {
        return true;
    };
    !base.eq_ignore_ascii_case(root.trim_end_matches('\\'))
        || !(subdir.eq_ignore_ascii_case("System32")
            || (name.eq_ignore_ascii_case("svchost.exe")
                && subdir.eq_ignore_ascii_case("SysWOW64")))
}

fn is_shell(name: &str) -> bool {
    [
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "wscript.exe",
        "cscript.exe",
        "pwsh",
        "sh",
        "bash",
        "zsh",
        "dash",
        "fish",
    ]
    .iter()
    .any(|n| n.eq_ignore_ascii_case(name))
}

impl Check {
    pub fn needs_two_rates(&self) -> bool {
        matches!(&self.probe, Probe::Custom { filter, .. } if filter.needs_two_rates())
    }

    pub fn matches(&self, p: &Process, parent: Option<&Process>) -> bool {
        match &self.probe {
            Probe::AppShell => parent.is_some_and(|parent| {
                [
                    "winword.exe",
                    "excel.exe",
                    "powerpnt.exe",
                    "acrord32.exe",
                    "outlook.exe",
                    "chrome.exe",
                    "msedge.exe",
                    "firefox.exe",
                    "firefox",
                    "chrome",
                    "chromium",
                    "soffice.bin",
                    "evince",
                    "okular",
                ]
                .iter()
                .any(|n| parent.name.eq_ignore_ascii_case(n))
            }),
            Probe::Custom {
                filter, parents, ..
            } => {
                (parents.is_empty()
                    || parent.is_some_and(|parent| {
                        parents.iter().any(|n| n.eq_ignore_ascii_case(&parent.name))
                    }))
                    && filter.matches(p, None, p.rss_delta)
            }
            _ => false,
        }
    }
}
