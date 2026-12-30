# Reviewing suspicious processes

Open **4 Review** or launch `rustymon --suspicious`. Each row has a score, a rule ID and a reason. Select it for the full score breakdown, press **Enter** for [process lineage](lineage.png) and details, or press **v** for its parent branch, including siblings with no findings. **A** opens alert history. In Activity, **v** jumps to the saved snapshot if it is still in memory.

The score adds the weights of active rules, capped at 100. Low is 1–39, medium is 40–69 and high is 70–100. The weights set a review priority. They have no statistical calibration. Legitimate updaters, packaging tools, development environments and application launchers can trigger these checks. Check the executable, its parent and the expected workload before drawing conclusions. RustyMon never terminates, quarantines or uploads a process.

## Try it on the included recording

Run from the extracted archive or project root with the binary on your PATH. On Windows use `.\rustymon.exe` for the local binary.

```sh
rustymon --replay examples/demo.jsonl --suspicious
rustymon --replay examples/demo.jsonl --events --filter 'event:alert'
rustymon --replay examples/demo.jsonl --events --filter 'event:alert risk>=70' --json
```

The demo contains five alerts. PID 6120 first triggers `shm-image` for 65 points. When `deleted-image` starts matching, it reaches 90. The second alert identifies only `deleted-image` as new. The process still carries both findings.

| Filter | Result |
| --- | --- |
| `suspicious` | Every row with a finding |
| `risk>=70` | Only high-priority rows |
| `rule:app-shell` | Rows matching this exact rule ID |
| `suspicious !rule:temp-image` | Hide rows with this finding, including rows that also match other rules |
| `event:alert` | Only new rule matches in Activity or the event stream |

A display filter changes the rows you see. It leaves collection and the scores unchanged. To remove one rule's contribution for a specific executable, use a path exception.

## Built-in checks

Use `rustymon --list-rules` to see the checks enabled on the current system.

| ID | Points | Applies to | Condition |
| --- | ---: | --- | --- |
| `temp-image` | 30 | Both | The executable runs from `/tmp/` or `/var/tmp/` on Linux, or the Windows path contains a component named `Temp`. |
| `shm-image` | 65 | Linux | The image path begins with `/dev/shm/` or `/run/shm/`. |
| `memfd-image` | 75 | Linux | The executable link starts with `/memfd:`. |
| `deleted-image` | 25 | Linux | The executable link ends with ` (deleted)`. A memfd image is excluded to avoid double scoring. |
| `kernel-name` | 70 | Linux | A process with a visible absolute executable path uses a kernel worker name such as `kthreadd` or `kworker/…`. |
| `system-name` | 80 | Windows | A selected system executable name appears outside its expected directory. |
| `app-shell` | 55 | Both | A known browser, document viewer or office application is the direct parent of a shell or script host. |

The Windows name check covers `csrss.exe`, `lsass.exe`, `services.exe`, `smss.exe`, `svchost.exe`, `wininit.exe` and `winlogon.exe`. It expects `System32` under the [system Windows directory](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-getsystemwindowsdirectoryw) and accepts `SysWOW64` for `svchost.exe`. It turns off if the system directory cannot be determined. See [MITRE ATT&CK on matching a legitimate name or location](https://attack.mitre.org/techniques/T1036/005/) for background. The [policy implementation](https://github.com/C15C01337/rustymon/blob/v0.2.0/src/detect/policy.rs) lists every name.

Linux reads [the executable link in procfs](https://man7.org/linux/man-pages/man5/proc_pid_exe.5.html). An unlinked program can keep running during a routine update, and [anonymous memory files](https://man7.org/linux/man-pages/man2/memfd_create.2.html) have legitimate uses. Windows reads the [process image path](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-queryfullprocessimagenamew) with limited query access. A path match cannot establish the publisher or integrity of the file.

## Write a policy

Start with [examples/rules.json](../examples/rules.json). Review the example exception before using it on a live machine. All top-level keys are optional. Only the named built-ins in `disable` are turned off.

```json
{
  "disable": [],
  "allow": [
    { "rule": "temp-image", "image": "/var/tmp/example-build/known-tool" }
  ],
  "rules": [
    {
      "id": "worker-surge",
      "score": 45,
      "reason": "A worker used at least one CPU for three samples",
      "names": ["worker", "worker.exe"],
      "when": "cpu>=100",
      "consecutive": 3
    }
  ]
}
```

Validate and list the effective policy before opening a live review or streaming its alerts.

```sh
rustymon --rules examples/rules.json --list-rules
rustymon --rules examples/rules.json --suspicious
rustymon --rules examples/rules.json --events --filter 'event:alert' --json --count 0
```

- Use a UTF-8 JSON file up to 256 KiB with up to 32 custom rules. The parser rejects unknown fields, duplicate rule IDs and unknown built-in IDs. Changes take effect on the next launch.
- Every rule needs a unique `id` of 1–40 lowercase ASCII letters, digits, dots, underscores or hyphens, a `score` of 1–100, a printable `reason` of 1–160 characters and at least one condition.
- All supplied condition groups must match. Within `names`, `parents` or `images` any listed item can match. Names compare the entire sampled name with ASCII case ignored. `parents` checks the direct parent seen in the same snapshot. Linux can truncate the name in [process stat](https://man7.org/linux/man-pages/man5/proc_pid_stat.5.html).
- `images` and `allow` require exact absolute paths. Linux uses case-sensitive comparison. Windows ignores ASCII case and uses backslashes, escaped in JSON as `"C:\\Tools\\worker.exe"`. There is no wildcard, variable or symlink expansion. An exception applies to one rule only. Prefer paths where only trusted users can replace the file.
- `when` accepts [process filters](../README.md#filters-and-watches) including `rise` and interval `growth`. It cannot depend on `risk`, `suspicious`, `rule` or `event`. Unknown numeric values fail comparisons. Use care when negating those tests.
- `consecutive` defaults to 1 and accepts 1–600. It counts consecutive evaluated samples of the same process identity. A miss or disappearance resets the streak. Hidden batch warmup reads do not count. Set `--count` high enough to observe a sustained condition.

## Coverage and privacy

The Review header reports how many evaluated processes had readable image paths. In full JSON snapshots, `host.detection` gives `checked`, `paths`, `cached`, `flagged` and `rules`. A matching process has an `assessment` with a score and a list of findings. An `alert` event includes `new_rules` when one or more rules start matching. The first evaluated sample includes existing matches. A continuing match does not emit another alert until it clears and reappears.

Detection skips dead tasks, zombies and Linux entries with no virtual or resident memory. Access restrictions and exits can prevent an image lookup. A missing image cannot match an image-based condition or exception. Name, parent and counter conditions can still run. A missing parent cannot satisfy a parent condition. Any process that starts and exits between snapshots can be missed.

RustyMon stores match bits keyed by PID and creation stamp. A name change refreshes them immediately. Otherwise image checks normally refresh after 5–10 seconds, so a same-name image replacement can be missed between checks. Use `--fresh` to refresh every scan or `--no-detect` to skip the detector. Opening the live inspector can still query details.

Recordings contain sampled names, rule IDs, scores and reasons. Keep secrets out of custom reasons. Raw executable paths, account names and command lines from the inspector stay out of recordings. Replays show recorded findings and cannot apply a new policy retroactively.
