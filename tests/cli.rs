//! These exercise the built executable, native counters and JSONL interchange.
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rustymon"))
}

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("start rustymon");
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn frames(output: &Output) -> Vec<Value> {
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[test]
fn batch_sees_parent_process_and_measures_its_threads() {
    let pid = std::process::id();
    let output = run(binary().args([
        "--threads",
        &pid.to_string(),
        "--json",
        "--interval",
        "100",
        "--count",
        "2",
    ]));
    let data = frames(&output);
    assert_eq!(data.len(), 2);
    for frame in &data {
        let processes = frame["processes"].as_array().unwrap();
        assert_eq!(processes.len(), 1);
        let p = &processes[0];
        assert_eq!(p["pid"], pid);
        assert!(p["cpu_percent"].is_number());
        assert!(p["threads"].as_u64().unwrap() >= 1);
        assert_eq!(p["start_id"], frame["thread_sample"]["start_id"]);
        assert_eq!(p["pid"], frame["thread_sample"]["pid"]);
        let threads = frame["thread_sample"]["entries"].as_array().unwrap();
        assert!(threads.iter().any(|t| t["cpu_percent"].is_number()));
        assert!(frame["host"]["memory_total"].as_u64().unwrap() > 0);
        assert!(frame["host"]["cpu_percent"].is_number());
    }
}

#[test]
fn capture_precedes_filtering_and_replays_without_live_details() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.jsonl");
    let output = run(binary()
        .args([
            "--count",
            "2",
            "-i",
            "50",
            "--no-io",
            "--instant",
            "--json",
            "--filter",
            "pid:0",
            "--record",
        ])
        .arg(&path));
    let filtered = frames(&output);
    assert_eq!(filtered.len(), 2);
    assert!(filtered[0]["processes"].as_array().unwrap().is_empty());
    let bytes = fs::read(&path).unwrap();
    let data = std::str::from_utf8(&bytes).unwrap();
    assert!(!data.contains("\"command\":"));
    assert!(!data.contains("\"executable\":"));
    let first: Value = serde_json::from_str(data.lines().next().unwrap()).unwrap();
    assert!(!first["processes"].as_array().unwrap().is_empty());
    assert!(first["processes"][0]["cpu_percent"].is_null());
    assert!(first["processes"][0]["io_bytes"].is_null());
    assert!(
        !binary()
            .args(["--instant", "--record"])
            .arg(&path)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(bytes, fs::read(&path).unwrap());
    let replay = run(binary()
        .arg("--replay")
        .arg(&path)
        .args(["--sort", "pid", "--limit", "2", "--json"]));
    let data = frames(&replay);
    assert_eq!(data.len(), 2);
    assert_eq!(first["timestamp_ms"], data[0]["timestamp_ms"]);
    assert_eq!(first["processes"][0], data[0]["processes"][0]);
    let rows = data[1]["processes"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0]["pid"].as_u64() < rows[1]["pid"].as_u64());
}

#[test]
fn default_redirected_output_is_text_and_has_no_terminal_control_sequences() {
    let output = run(binary().args(["-i", "50"]));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("PID") && text.contains("CPU%") && text.contains("PROCESS"));
    assert!(!text.contains('\x1b'));
    assert_eq!(text.matches("RustyMon  ").count(), 1);
}

#[test]
fn benchmark_has_monotonic_percentiles() {
    let output = run(binary().args(["--bench", "5", "--no-io", "--json"]));
    let data = frames(&output);
    assert_eq!(data.len(), 1);
    let v = &data[0];
    assert_eq!(v["scans"], 5);
    assert_eq!(v["io_enabled"], false);
    assert!(v["mean_processes"].as_f64().unwrap() >= 1.0);
    assert!(v["p50_us"].as_f64() <= v["p95_us"].as_f64());
    assert!(v["p95_us"].as_f64() <= v["p99_us"].as_f64());
}

#[test]
fn invalid_parameters_exit_without_writing_data() {
    for args in [
        ["-i", "0"],
        ["--filter", "mem>oops"],
        ["--bench", "0"],
        ["--history", "0"],
        ["--history-rows", "0"],
    ] {
        let result = binary().args(args).output().unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}

#[test]
fn watch_is_independent_of_output_filter_and_does_not_repeat() {
    let pid = std::process::id();
    let result = run(binary().args([
        "--json",
        "--events",
        "--watch",
        &format!("pid:{pid}"),
        "--filter",
        "event:watch",
        "--count",
        "3",
        "--interval",
        "60",
    ]));
    let events = frames(&result);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "watch");
    assert_eq!(events[0]["process"]["pid"], pid);
}

#[test]
#[cfg(target_os = "linux")]
fn parallel_scans_merge_without_duplicate_or_missing_ids() {
    let result = run(binary().args([
        "--workers",
        "3",
        "--json",
        "--count",
        "3",
        "--sort",
        "pid",
        "--interval",
        "80",
    ]));
    let data = frames(&result);
    assert_eq!(data.len(), 3);
    for f in data {
        let processes = f["processes"].as_array().unwrap();
        assert!(processes.iter().any(|p| p["pid"] == std::process::id()));
        assert!(
            processes
                .windows(2)
                .all(|pair| pair[0]["pid"].as_u64() < pair[1]["pid"].as_u64())
        );
    }
}

#[test]
#[cfg(target_os = "linux")]
fn low_file_limit_constrains_parallel_readers() {
    let out = run(Command::new("sh")
        .args([
            "-c",
            r#"ulimit -n 16 && exec "$1" --workers 16 --bench 3 --json"#,
            "sh",
        ])
        .arg(env!("CARGO_BIN_EXE_rustymon")));
    let data = frames(&out);
    assert_eq!(data[0]["workers"], 2);
    assert!(data[0]["mean_processes"].as_f64().unwrap() > 0.0);
}

#[test]
fn demo_replays_thread_history_and_a_disappearance() {
    let events = frames(&run(binary().args([
        "--replay",
        "examples/demo.jsonl",
        "--events",
        "--filter",
        "event:gone",
        "--json",
    ])));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["process"]["name"], "git");
    let snapshots = frames(&run(binary().args([
        "--replay",
        "examples/demo.jsonl",
        "--threads",
        "4412",
        "--json",
    ])));
    assert_eq!(snapshots.len(), 48);
    for f in snapshots {
        assert_eq!(f["platform"], "linux");
        assert_eq!(f["processes"][0]["pid"], 4412);
        assert_eq!(f["thread_sample"]["entries"].as_array().unwrap().len(), 12);
        assert!(f["processes"][0].get("observed_at").is_none());
    }
}

#[test]
fn core_views_support_limits_sparse_ids_and_spike_replay() {
    let data = frames(&run(
        binary().args(["--cores", "--json", "-l", "1", "-i", "80"])
    ));
    assert_eq!(data[0]["core_ids"].as_array().unwrap().len(), 1);
    assert_eq!(data[0]["cores"].as_array().unwrap().len(), 1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cores.jsonl");
    let mut snapshot = frames(&run(binary().args(["--instant", "-j", "-l", "1"]))).remove(0);
    let host = &mut snapshot["host"];
    host["core_ids"] = serde_json::json!([0, 7]);
    host["cores"] = serde_json::json!([8, 93]);
    host["spikes"] = serde_json::json!([{"core":7, "previous_percent":15,"cpu_percent":93}]);
    fs::write(&path, snapshot.to_string()).unwrap();
    let spikes = frames(&run(binary()
        .arg("--replay")
        .arg(&path)
        .args(["--json", "--spikes"])));
    assert_eq!(spikes.len(), 1);
    assert_eq!(spikes[0]["core"], 7);
    assert_eq!(spikes[0]["cpu_percent"], 93.0);
    assert_eq!(spikes[0]["timestamp_ms"], snapshot["timestamp_ms"]);
    let limited = frames(&run(binary()
        .arg("--replay")
        .arg(&path)
        .args(["--json", "--cores", "-l", "1"])));
    assert!(limited[0]["spikes"].as_array().unwrap().is_empty());
    snapshot["host"]["core_ids"] = serde_json::json!([0, 0]);
    fs::write(&path, snapshot.to_string()).unwrap();
    assert!(
        !binary()
            .arg("--replay")
            .arg(&path)
            .arg("--spikes")
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn detection_alerts_filter_and_replay_without_rereading_policy_or_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    let log = dir.path().join("alert.jsonl");
    let pid = std::process::id();
    let config = serde_json::json!({"rules":[
        {"id":"sample-test","score":61,"when":format!("pid:{pid}"),"reason":"Test process"}
    ]});
    fs::write(&path, config.to_string()).unwrap();
    let listed = frames(&run(binary()
        .arg("--rules")
        .arg(&path)
        .args(["--list-rules", "--json"])));
    assert!(listed.iter().any(|r| r["rule"] == "sample-test"));
    let alert = frames(&run(binary()
        .arg("--rules")
        .arg(&path)
        .args([
            "--json",
            "--events",
            "--filter",
            "event:alert rule:sample-test",
            "--count",
            "3",
            "-i",
            "60",
            "--record",
        ])
        .arg(&log)));
    assert_eq!(alert.len(), 1);
    assert_eq!(alert[0]["process"]["pid"], pid);
    assert_eq!(alert[0]["kind"], "alert");
    fs::write(&path, "{}").unwrap();
    let replay = frames(&run(binary().arg("--replay").arg(&log).args([
        "--json",
        "--suspicious",
        "--filter",
        "risk>=61 rule:sample-test",
    ])));
    assert_eq!(replay.len(), 3);
    for frame in &replay {
        assert_eq!(frame["processes"].as_array().unwrap().len(), 1);
        assert_eq!(frame["processes"][0]["pid"], pid);
        assert!(frame["host"]["detection"]["checked"].as_u64().unwrap() > 0);
        assert!(frame["host"]["detection"]["flagged"].as_u64().unwrap() > 0);
    }
    let negative = frames(&run(binary().arg("--replay").arg(&log).args([
        "--json",
        "--filter",
        &format!("!suspicious pid:{pid}"),
    ])));
    assert!(
        negative
            .iter()
            .all(|f| f["processes"].as_array().unwrap().is_empty())
    );
    let cutoff = frames(&run(binary().args(["--instant", "--json", "--no-detect"])));
    assert!(cutoff[0]["host"].get("detection").is_none());
    assert!(
        cutoff[0]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("assessment").is_none())
    );
}

#[test]
fn invalid_policy_fails_before_recording_and_example_is_valid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    let log = dir.path().join("out.jsonl");
    fs::write(
        &path,
        r#"{"rules":[{"id":"bad","score":0,"when":"pid:1","reason":"invalid score"}]}"#,
    )
    .unwrap();
    let output = binary()
        .arg("--rules")
        .arg(&path)
        .arg("--record")
        .arg(&log)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!log.exists());
    let example = frames(&run(binary().args([
        "--rules",
        "examples/rules.json",
        "--list-rules",
        "--json",
    ])));
    assert!(
        example
            .iter()
            .any(|r| r["rule"] == "sustained-worker" && r["consecutive"] == 5)
    );
}

#[test]
fn demo_replays_spikes_and_marks_the_added_rule_on_secondary_alerts() {
    let from_demo = |options: &[&str]| {
        frames(&run(binary()
            .args(["--replay", "examples/demo.jsonl", "--json"])
            .args(options)))
    };
    let sp = from_demo(&["--spikes"]);
    assert!(sp.len() >= 12);
    assert!(sp.iter().all(|s| s["cpu_percent"].as_f64().unwrap() >= 75.0
        && s["cpu_percent"].as_f64().unwrap() - s["previous_percent"].as_f64().unwrap() >= 30.0));
    let alerts = from_demo(&["--events", "-f", "event:alert pid:6120"]);
    assert_eq!(alerts.len(), 2);
    assert_eq!(alerts[0]["new_rules"], serde_json::json!(["shm-image"]));
    assert_eq!(alerts[1]["new_rules"], serde_json::json!(["deleted-image"]));
    assert_eq!(alerts[1]["process"]["assessment"]["score"], 90);
    let queue = from_demo(&["--suspicious"]);
    let rows = queue.last().unwrap()["processes"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["name"], "sync-helper");
    assert!(
        rows.windows(2)
            .all(|p| p[0]["assessment"]["score"].as_u64() >= p[1]["assessment"]["score"].as_u64())
    );
}

#[test]
fn standalone_cores_skip_processes_but_recording_preserves_them_and_primes_spikes() {
    let data = frames(&run(binary().args(["--cores", "--bench", "3", "--json"])));
    assert_eq!(data[0]["cores_only"], true);
    assert_eq!(data[0]["detection"], false);
    assert_eq!(data[0]["mean_processes"], 0.0);
    assert!(data[0]["logical_cpus"].as_u64().unwrap() > 0);
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("cores.jsonl");
    let start = std::time::Instant::now();
    run(binary()
        .args(["--once", "--spikes", "--interval", "85", "--record"])
        .arg(&file));
    assert!(start.elapsed() >= std::time::Duration::from_millis(160));
    let one: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert!(!one["processes"].as_array().unwrap().is_empty());
    assert!(one["host"]["detection"].is_object());
}

#[test]
fn change_rules_get_two_adjacent_rates_in_the_first_visible_sample() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("rise.json");
    let config = serde_json::json!({"rules":[
        {"id":"observed","score":1,"reason":"A measured change","when":format!("pid:{} rise>=-100000pp",std::process::id())}
    ]});
    fs::write(&path, config.to_string()).unwrap();
    let data = frames(&run(binary().arg("--rules").arg(&path).args([
        "-j",
        "--once",
        "-i",
        "75",
        "-f",
        "rule:observed",
    ])));
    assert_eq!(data[0]["processes"].as_array().unwrap().len(), 1);
    assert!(data[0]["processes"][0]["cpu_delta"].is_number());
    assert_eq!(
        data[0]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "alert")
            .count(),
        1
    );
}

#[test]
fn seek_selects_one_incident_and_resumes_only_when_requested() {
    let seek = |target: &str, extras: &[&str]| {
        frames(&run(binary()
            .args([
                "--replay",
                "examples/demo.jsonl",
                "--seek",
                target,
                "--json",
            ])
            .args(extras)))
    };
    let results = seek("last-alert", &[]);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["timestamp_ms"], 1_786_614_017_000_u64);
    assert_eq!(results[0]["events"][0]["new_rules"][0], "deleted-image");
    assert_eq!(seek("last-alert", &["--count", "0"]).len(), 14);
    let more = seek("last-watch", &["--count", "2"]);
    assert_eq!(more.len(), 2);
    assert_eq!(more[0]["timestamp_ms"], 1_786_614_020_000_u64);
    assert_eq!(more[1]["timestamp_ms"], 1_786_614_020_500_u64);
    let latest = seek("latest", &["--cores"]);
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0]["spikes"][0]["core"], 2);
    assert_eq!(latest, seek("last-spike", &["--cores"]));
}

#[test]
fn quiet_rolling_capture_and_seek_are_available_on_the_build_host() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("run");
    let result = run(binary().arg("--record-dir").arg(&path).args([
        "--record-mib",
        "8",
        "--count",
        "3",
        "--interval",
        "80",
        "--watch",
        "pid>0",
    ]));
    assert!(result.stdout.is_empty());
    let all = frames(&run(binary().arg("--replay").arg(&path).arg("--json")));
    assert_eq!(all.len(), 3);
    assert!(!all[0]["processes"].as_array().unwrap().is_empty());
    let at_watch = frames(&run(binary().arg("--replay").arg(&path).args([
        "--seek",
        "last-watch",
        "--json",
    ])));
    assert!(
        at_watch[0]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "watch")
    );
    let latest = frames(&run(binary()
        .arg("--replay")
        .arg(&path)
        .args(["--seek", "latest", "--json"])));
    assert_eq!(latest, all[2..]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        for item in fs::read_dir(&path).unwrap() {
            assert_eq!(
                item.unwrap().metadata().unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }
    assert!(
        !binary()
            .arg("--record-dir")
            .arg(&path)
            .arg("--once")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        frames(&run(binary().arg("--replay").arg(&path).arg("--json"))),
        all
    );
}

#[test]
fn seek_handles_legacy_files_and_reports_missing_incidents() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("legacy.jsonl");
    let line = include_str!("../examples/demo.jsonl")
        .lines()
        .next()
        .unwrap();
    let mut f: Value = serde_json::from_str(line).unwrap();
    f["version"] = 1.into();
    let host = f["host"].as_object_mut().unwrap();
    host.remove("core_ids");
    host.remove("spikes");
    fs::write(&path, serde_json::to_string(&f).unwrap()).unwrap();
    let sample = frames(&run(binary()
        .arg("--replay")
        .arg(&path)
        .args(["--seek", "latest", "--json"])));
    assert_eq!(sample[0]["version"], 1);
    let missing = binary()
        .arg("--replay")
        .arg(&path)
        .args(["--seek", "last-spike", "--json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("last CPU spike not found"));
}

#[test]
fn rolling_and_seek_options_require_consistent_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("new");
    for args in [
        &["--seek", "last-spike"][..],
        &["--record-mib", "5"],
        &["--replay", "examples/demo.jsonl", "--seek", "unknown"],
    ] {
        assert!(
            !binary()
                .args(args)
                .arg("--once")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    for args in [
        &["--record-mib", "0"][..],
        &["--replay", "examples/demo.jsonl"],
        &["--filter", "cpu>1"],
        &["--json"],
    ] {
        assert!(
            !binary()
                .arg("--record-dir")
                .arg(&path)
                .arg("--once")
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!path.exists());
    }
}

#[test]
fn age_is_relative_to_recorded_end_and_can_exclude_newer_incidents() {
    let query = |ago: &str, opts: &[&str]| {
        binary()
            .args([
                "--replay",
                "examples/demo.jsonl",
                "--json",
                "--ago",
                ago,
                "-i",
                "50",
            ])
            .args(opts)
            .output()
            .unwrap()
    };
    let f = frames(&query("501ms", &[]));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0]["timestamp_ms"], 1_786_614_022_500_u64);
    let f = frames(&query("1s", &["--seek", "last-spike"]));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0]["timestamp_ms"], 1_786_614_022_000_u64);
    assert_eq!(f[0]["host"]["spikes"][0]["core"], 6);
    let f = frames(&query("23500ms", &["--count", "2"]));
    assert_eq!(f.len(), 2);
    assert_eq!(f[0]["timestamp_ms"], 1_786_614_000_000_u64);
    for invalid in [
        "0s",
        "1",
        "30msX",
        "1.5m",
        "3m",
        "1h",
        "18446744073709551615h",
    ] {
        let result = query(invalid, &[]);
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{invalid}"
        );
    }
    let without_replay = binary().args(["--ago", "3m", "--once"]).output().unwrap();
    assert!(!without_replay.status.success());
}

#[test]
fn recording_info_distinguishes_disk_coverage_from_tui_history() {
    let demo = "examples/demo.jsonl";
    let summary = run(binary().args(["--replay", demo, "--info"]));
    let text = String::from_utf8(summary.stdout).unwrap();
    for part in ["23.5s", "09:40:00.000 UTC", "09:40:23.500 UTC"] {
        assert!(text.contains(part), "{text}");
    }
    let result = frames(&run(binary().args(["--info", "--replay", demo, "--json"])));
    assert_eq!(
        result,
        [serde_json::json!({
            "files": 1, "bytes": fs::metadata(demo).unwrap().len(),
            "first_ms": 1_786_614_000_000_u64,
            "last_ms": 1_786_614_023_500_u64,
            "span_ms": 23_500
        })]
    );
    let too_old = binary()
        .args(["--replay", demo, "--ago", "3m"])
        .output()
        .unwrap();
    assert!(!too_old.status.success() && too_old.stdout.is_empty());
    assert!(String::from_utf8_lossy(&too_old.stderr).contains("recorded span 23.5s"));

    for args in [
        &["--info"][..],
        &["--info", "--replay", demo, "--history", "2"],
        &["--info", "--replay", demo, "--seek", "latest"],
        &["--info", "--replay", demo, "--ago", "3m"],
    ] {
        assert!(!binary().args(args).output().unwrap().status.success());
    }
}

#[test]
fn recording_info_ignores_unfinished_rolling_writes_and_handles_clock_steps() {
    let tmp = tempfile::tempdir().unwrap();
    let input = include_str!("../examples/demo.jsonl");
    let first = input.lines().next().unwrap();
    let last = input.lines().last().unwrap();
    let a = tmp.path().join("rustymon-00000000000000000009.jsonl");
    let b = tmp.path().join("rustymon-00000000000000000010.jsonl");
    let info = || {
        frames(&run(binary()
            .arg("--replay")
            .arg(tmp.path())
            .args(["--info", "--json"])))
    };
    fs::write(&a, format!("{first}\n")).unwrap();
    fs::write(&b, "{\"version\":").unwrap();
    assert_eq!(info()[0]["span_ms"], 0);
    fs::write(&b, format!("{last}\npartial")).unwrap();
    fs::write(tmp.path().join("ignore.jsonl"), "unrelated data").unwrap();
    let result = info();
    assert_eq!(result[0]["files"], 2);
    assert_eq!(result[0]["span_ms"], 23_500);
    assert_eq!(result[0]["bytes"], first.len() + last.len() + 2);
    fs::write(&a, format!("{last}\n")).unwrap();
    fs::write(&b, format!("{first}\n")).unwrap();
    assert!(info()[0]["span_ms"].is_null());
    fs::write(&a, "").unwrap();
    fs::write(&b, "partial").unwrap();
    assert!(
        !binary()
            .arg("--replay")
            .arg(tmp.path())
            .arg("--info")
            .output()
            .unwrap()
            .status
            .success()
    );
}
