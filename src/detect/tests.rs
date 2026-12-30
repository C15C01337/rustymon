use super::*;
use crate::{
    filter::Filter,
    model::{Process, fixture},
};

fn detector(config: &str, platform: Platform) -> Detector {
    Detector::new(Policy::test(config, platform).unwrap(), false)
}

fn task(platform: Platform, name: &str) -> Frame {
    let mut f = fixture(&[(101, 0)]);
    f.platform = platform;
    f.processes[0].name = name.into();
    f
}

fn check(platform: Platform, name: &str, path: Option<&str>) -> Process {
    let mut f = task(platform, name);
    detector("{}", platform).inspect(&mut f, None, Instant::now(), |_| path.map(String::from));
    f.processes.remove(0)
}

#[test]
fn linux_checks_use_paths_and_avoid_double_counting_anonymous_images() {
    let linux = |name, path| check(Platform::Linux, name, Some(path));
    let memfd = linux("job", "/memfd:job (deleted)");
    assert_eq!(memfd.risk(), 75);
    assert_eq!(memfd.findings()[0].rule, "memfd-image");
    assert_eq!(linux("job", "/var/tmp/x (deleted)").risk(), 55);
    assert_eq!(linux("job", "/var/tmpx/x").risk(), 0);
    assert_eq!(linux("job", "/dev/shm/job").risk(), 65);
    assert_eq!(linux("kworker/0:1", "/dev/shm/x (deleted)").risk(), 100);
    assert_eq!(check(Platform::Linux, "[kthreadd]", None).risk(), 0);
    assert_eq!(linux("[kthreadd]", "/usr/bin/x").risk(), 70);
    assert_eq!(linux("my-kworker", "/home/me/kworker").risk(), 0);
    assert!(
        Filter::parse("suspicious risk>=75 rule:MEMFD-image")
            .unwrap()
            .matches(&memfd, None, None)
    );
    assert!(
        !Filter::parse("!suspicious | rule:deleted-image")
            .unwrap()
            .matches(&memfd, None, None)
    );
}

#[test]
fn windows_system_names_require_the_actual_system_directory() {
    let windows = |path| check(Platform::Windows, "svc", Some(path)).risk();
    assert_eq!(windows(r"c:\WINDOWS\system32\LSASS.EXE"), 0);
    assert_eq!(windows(r"C:\Windows\SysWOW64\svchost.exe"), 0);
    assert_eq!(windows(r"C:\Windows\System32\tools\lsass.exe"), 80);
    assert_eq!(windows(r"D:\Windows\System32\wininit.exe"), 80);
    assert_eq!(windows(r"C:\Users\Me\AppData\Local\Temp\lsass.exe"), 100);
    assert_eq!(windows(r"C:\Windows\Temp\setup.exe"), 30);
    assert_eq!(windows(r"C:\Windows\TempData\setup.exe"), 0);
    assert_eq!(windows(r"C:\Other\lsass.exe.backup"), 0);
}

#[test]
fn only_direct_parents_with_valid_identity_trigger_shell_rules() {
    let mut frame = fixture(&[(11, 0), (22, 11)]);
    frame.processes[0].name = "WINWORD.EXE".into();
    frame.processes[1].name = "pwsh.exe".into();
    let mut first = frame.clone();
    let mut d = detector("{}", Platform::Windows);
    d.inspect(&mut first, None, Instant::now(), |_| None);
    assert_eq!(first.processes[1].findings()[0].rule, "app-shell");
    let coverage = first.host.detection.unwrap();
    assert_eq!(
        (coverage.paths, coverage.checked, coverage.flagged),
        (0, 2, 1)
    );
    frame.processes[0].start_id += 1;
    d.inspect(&mut frame, None, Instant::now(), |_| None);
    assert_eq!(frame.processes[1].risk(), 0);
}

#[test]
fn exact_per_rule_exceptions_preserve_independent_signals() {
    let config = r#"{
        "disable":["deleted-image"],
        "allow":[{"rule":"temp-image","image":"/tmp/tool"}],
        "rules":[{"id":"unusual","score":14,"reason":"Unexpected job",
                  "images":["/tmp/tool"],"names":["x"],"when":"pid:101"}]
    }"#;
    let score = |path: &str| {
        let mut d = detector(config, Platform::Linux);
        let mut f = task(Platform::Linux, "x");
        d.inspect(&mut f, None, Instant::now(), |_| Some(path.to_string()));
        f.processes[0].risk()
    };
    assert_eq!(score("/tmp/tool"), 14);
    assert_eq!(score("/tmp/tool2"), 30);
    assert_eq!(score("/tmp/TOOL"), 30);
    assert_eq!(score("/tmp/tool (deleted)"), 30);
    assert_eq!(score("/usr/bin/x (deleted)"), 0);
}

#[test]
fn streaks_reset_on_false_and_pid_reuse_and_alerts_only_fire_on_entry() {
    let mut d = detector(
        r#"{"rules":[{"id":"busy","score":42,"reason":"High activity","when":"cpu>60","consecutive":2}]}"#,
        Platform::Linux,
    );
    let mut last = None;
    let now = Instant::now();
    for (start, cpu, risk, alerts) in [
        (1, 70.0, 0, 0),
        (1, 3.0, 0, 0),
        (1, 70.0, 0, 0),
        (1, 70.0, 42, 1),
        (1, 70.0, 42, 0),
        (1, 10.0, 0, 0),
        (1, 75.0, 0, 0),
        (1, 80.0, 42, 1),
        (2, 80.0, 0, 0),
        (2, 80.0, 42, 1),
    ] {
        let mut f = task(Platform::Linux, "worker");
        f.processes[0].start_id = start;
        f.processes[0].cpu_percent = Some(cpu);
        f.events.push(Event {
            kind: EventKind::Cpu,
            process: f.processes[0].clone(),
        });
        d.inspect(&mut f, last.as_ref(), now, |_| None);
        assert_eq!(f.processes[0].risk(), risk);
        assert_eq!(f.events[0].process.risk(), risk);
        assert_eq!(f.events.len(), 1 + alerts);
        if alerts > 0 {
            assert_eq!(f.events[1].kind, EventKind::Alert);
        }
        assert_eq!(d.cache.len(), 1);
        last = Some(f);
    }
    d.inspect(&mut fixture(&[]), last.as_ref(), now, |_| unreachable!());
    assert!(d.cache.is_empty());
}

#[test]
fn metadata_refresh_is_staggered_and_never_serializes_the_image() {
    let mut d = detector("{}", Platform::Linux);
    let now = Instant::now();
    let mut a = task(Platform::Linux, "sample");
    d.inspect(&mut a, None, now, |_| Some("/tmp/private-location".into()));
    assert!(
        !serde_json::to_string(&a)
            .unwrap()
            .contains("private-location")
    );
    let mut b = task(Platform::Linux, "sample");
    d.inspect(
        &mut b,
        Some(&a),
        now + Duration::from_secs(1),
        |_| unreachable!(),
    );
    assert_eq!(b.host.detection.as_ref().unwrap().cached, 1);
    assert_eq!(b.processes[0].risk(), 30);
    assert!(b.events.is_empty());
    let mut c = task(Platform::Linux, "sample");
    d.inspect(&mut c, Some(&b), now + Duration::from_secs(11), |_| None);
    assert_eq!(c.processes[0].risk(), 0);
    let mut renamed = task(Platform::Linux, "other");
    d.inspect(
        &mut renamed,
        Some(&c),
        now + Duration::from_secs(12),
        |_| Some("/dev/shm/job".into()),
    );
    assert_eq!(renamed.processes[0].risk(), 65);
    d.fresh = true;
    let mut next = task(Platform::Linux, "other");
    d.inspect(
        &mut next,
        Some(&renamed),
        now + Duration::from_secs(13),
        |_| None,
    );
    assert_eq!(next.processes[0].risk(), 0);
}

#[test]
fn rule_file_rejects_typos_recursion_and_broad_exceptions() {
    for text in [
        r#"{"disbale":["system-name"]}"#,
        r#"{"disable":["missing"]}"#,
        r#"{"allow":[{"rule":"missing","image":"/bin/tool"}]}"#,
        r#"{"allow":[{"rule":"temp-image","image":"/tmp/*"}]}"#,
        r#"{"allow":[{"rule":"temp-image","image":"tool.exe"}]}"#,
        r#"{"rules":[{"id":"temp-image","score":50,"reason":"x","when":"sh"}]}"#,
        r#"{"rules":[{"id":"x","score":50,"reason":"x","when":"event:alert"}]}"#,
        r#"{"rules":[{"id":"x","score":50,"reason":"x","when":"risk>0"}]}"#,
        r#"{"rules":[{"id":"x","score":50,"reason":"x","when":"!suspicious"}]}"#,
        r#"{"rules":[{"id":"x","score":50,"reason":"x","when":"rule:x"}]}"#,
        r#"{"rules":[{"id":"x","score":50,"reason":"x","when":"t","consecutive":0}]}"#,
        r#"{"rules":[{"id":"x","score":101,"reason":"x","when":"age>1m"}]}"#,
        r#"{"rules":[{"id":"x","score":40,"reason":"x"}]}"#,
    ] {
        assert!(Policy::test(text, Platform::Linux).is_err(), "{text}");
    }
}
