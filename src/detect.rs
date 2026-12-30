//! Local read-only triage. No executable paths or command lines are saved in
//! the detection cache or the recording. A finding is a reason to investigate.
mod policy;

use crate::{
    model::{Assessment, Coverage, Event, EventKind, Frame, Key, Platform, State},
    platform,
};
use compact_str::CompactString;
use policy::{Policy, Profile};
use std::{
    collections::HashMap,
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};

struct Cached {
    name: CompactString,
    profile: Profile,
    expires: Instant,
    seen: u64,
    // Allocated only when a consecutive-sample condition first matches.
    streaks: Vec<u16>,
}

pub struct Detector {
    policy: Policy,
    fresh: bool,
    generation: u64,
    cache: HashMap<Key, Cached>,
}

impl Detector {
    pub fn load(path: Option<&Path>, fresh: bool) -> io::Result<Self> {
        Ok(Self::new(Policy::load(path)?, fresh))
    }

    fn new(policy: Policy, fresh: bool) -> Self {
        Self {
            policy,
            fresh,
            generation: 0,
            cache: HashMap::new(),
        }
    }

    pub fn needs_two_rates(&self) -> bool {
        self.policy.checks.iter().any(|c| c.needs_two_rates())
    }

    pub fn list(&self, out: &mut impl Write, json: bool) -> io::Result<()> {
        if !json {
            writeln!(
                out,
                "{:<24} {:>5} {:>7}  REASON",
                "RULE", "SCORE", "SAMPLES"
            )?;
        }
        for c in &self.policy.checks {
            let f = &c.finding;
            if json {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({
                        "rule":f.rule, "score":f.score, "reason":f.reason, "consecutive":c.consecutive
                    })
                )?;
            } else {
                writeln!(
                    out,
                    "{:<24} {:>5} {:>7}  {}",
                    f.rule, f.score, c.consecutive, f.reason
                )?;
            }
        }
        Ok(())
    }

    pub fn evaluate(&mut self, frame: &mut Frame, previous: Option<&Frame>) {
        self.inspect(frame, previous, Instant::now(), platform::image_path);
    }

    fn inspect(
        &mut self,
        frame: &mut Frame,
        previous: Option<&Frame>,
        now: Instant,
        mut image: impl FnMut(Key) -> Option<String>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let mut coverage = Coverage {
            rules: self.policy.checks.len() as u32,
            ..Coverage::default()
        };
        let original_events = frame.events.len();
        for i in 0..frame.processes.len() {
            let p = &frame.processes[i];
            if matches!(p.state, State::Zombie | State::Dead)
                || (frame.platform == Platform::Linux && p.virtual_bytes == 0 && p.rss_bytes == 0)
            {
                continue;
            }
            coverage.checked += 1;
            let key = p.key();
            let cache = self.cache.entry(key).or_insert_with(|| Cached {
                name: p.name.clone(),
                profile: Profile::default(),
                expires: now,
                seen: 0,
                streaks: Vec::new(),
            });
            cache.seen = self.generation;
            if self.fresh || cache.expires <= now || cache.name != p.name {
                let path = image(key);
                let profile = self.policy.profile(&p.name, path.as_deref());
                if cache.name != p.name || profile.dynamic != cache.profile.dynamic {
                    cache.streaks.clear();
                }
                cache.name.clone_from(&p.name);
                cache.profile = profile;
                // Spread metadata I/O over time, independently of the sampling rate.
                let jitter = u64::from(p.pid.wrapping_mul(2654435761) % 5_001);
                cache.expires = now + Duration::from_millis(5_000 + jitter);
            } else {
                coverage.cached += 1;
            }
            coverage.paths += u32::from(cache.profile.available);
            let mut hits = cache.profile.direct;
            let mut dynamic = cache.profile.dynamic;
            if dynamic != 0 {
                let parent = frame.parent(p);
                while dynamic != 0 {
                    let index = dynamic.trailing_zeros() as usize;
                    dynamic &= dynamic - 1;
                    let check = &self.policy.checks[index];
                    let matched = check.matches(p, parent);
                    if check.consecutive > 1 {
                        if !matched && cache.streaks.is_empty() {
                            continue;
                        }
                        if cache.streaks.is_empty() {
                            cache.streaks.resize(self.policy.checks.len(), 0);
                        }
                        let value = &mut cache.streaks[index];
                        *value = if matched { value.saturating_add(1) } else { 0 };
                        if *value < check.consecutive {
                            continue;
                        }
                    }
                    if matched {
                        hits |= 1 << index;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            coverage.flagged += 1;
            let mut assessment = Assessment {
                score: 0,
                findings: Vec::with_capacity(hits.count_ones() as usize),
            };
            let before = previous.and_then(|f| f.lookup(key));
            let mut new_rules = Vec::new();
            while hits != 0 {
                let index = hits.trailing_zeros() as usize;
                hits &= hits - 1;
                let finding = &self.policy.checks[index].finding;
                assessment.score = (assessment.score + finding.score).min(100);
                if !before.is_some_and(|old| old.findings().iter().any(|f| f.rule == finding.rule))
                {
                    new_rules.push(finding.rule.clone());
                }
                assessment.findings.push(finding.clone());
            }
            assessment
                .findings
                .sort_unstable_by_key(|f| std::cmp::Reverse(f.score));
            let p = &mut frame.processes[i];
            p.assessment = Some(Box::new(assessment));
            if !new_rules.is_empty() {
                frame.events.push(Event {
                    kind: EventKind::Alert,
                    new_rules,
                    process: p.clone(),
                });
            }
        }
        // Counters and lifecycle events are calculated before rule evaluation.
        // Keep the last known assessment on GONE, including when PIDs are reused.
        if coverage.flagged > 0 {
            for event in &mut frame.events[..original_events] {
                if event.kind != EventKind::Gone
                    && let Ok(i) = frame
                        .processes
                        .binary_search_by_key(&event.process.pid, |p| p.pid)
                    && frame.processes[i].key() == event.process.key()
                {
                    event
                        .process
                        .assessment
                        .clone_from(&frame.processes[i].assessment);
                }
            }
        }
        self.cache.retain(|_, row| row.seen == self.generation);
        frame.host.detection = Some(coverage);
    }
}

#[cfg(test)]
mod tests;
