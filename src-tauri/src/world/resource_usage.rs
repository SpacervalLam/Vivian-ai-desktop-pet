//! Fresh, on-demand diagnostics. Never run this on the background metrics timer.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Default, Debug)]
pub(crate) struct Usage {
    pub name: String,
    pub count: u32,
    pub bytes: u64,
    pub peak: u64,
    pub cpu_pct: f32,
}

pub(crate) struct Sample {
    pub elapsed_ms: u64,
    pub cpu_pct: f32,
    pub used: u64,
    pub total: u64,
    pub companion: Option<Usage>,
    pub others: Vec<Usage>,
}

impl Sample {
    pub fn groups(&self) -> impl Iterator<Item = &Usage> {
        self.companion.iter().chain(&self.others)
    }
}

// Count only descendants of this instance. Other applications also host
// WebView2. A parent that started later is a reused PID, not an ancestor.
fn descendants(root: u32, parents: &HashMap<u32, (Option<u32>, u64)>) -> HashSet<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, &(parent, born)) in parents {
        if let Some(parent) = parent {
            if parents
                .get(&parent)
                .is_some_and(|&(_, start)| start <= born)
            {
                children.entry(parent).or_default().push(pid);
            }
        }
    }
    let mut found = HashSet::new();
    let mut pending = vec![root];
    while let Some(pid) = pending.pop() {
        if found.insert(pid) {
            if let Some(ids) = children.remove(&pid) {
                pending.extend(ids);
            }
        }
    }
    found
}

pub(crate) fn sample() -> Option<Sample> {
    let mut sys = System::new();
    // Windows sysinfo needs the logical CPU count before the first process
    // refresh. Its per-process percentages use one full core as 100%.
    sys.refresh_cpu_usage();
    let cores = sys.cpus().len();
    if cores == 0 {
        return None;
    }
    let cpu = ProcessRefreshKind::new().with_cpu();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, cpu);
    let start = Instant::now();
    let baseline: HashMap<_, _> = sys
        .processes()
        .iter()
        .map(|(&pid, p)| (pid, p.start_time()))
        .collect();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(500)));
    sys.refresh_cpu_usage();
    if sys.refresh_processes_specifics(ProcessesToUpdate::All, true, cpu.with_memory()) == 0 {
        return None;
    }
    let elapsed_ms = start.elapsed().as_millis() as u64;
    sys.refresh_memory();
    if sys.total_memory() == 0 {
        return None;
    }
    let parents = sys
        .processes()
        .iter()
        .map(|(pid, p)| {
            (
                pid.as_u32(),
                (p.parent().map(|id| id.as_u32()), p.start_time()),
            )
        })
        .collect();
    let own = descendants(std::process::id(), &parents);
    let mut companion = None;
    let mut groups = HashMap::new();
    for (pid, p) in sys.processes() {
        if pid.as_u32() == 0 || p.name().is_empty() {
            continue;
        }
        let group = if own.contains(&pid.as_u32()) {
            companion.get_or_insert_with(|| Usage {
                name: "Vivian".into(),
                ..Usage::default()
            })
        } else {
            let name = p.name().to_string_lossy();
            groups.entry(name.to_lowercase()).or_insert_with(|| Usage {
                name: name.into_owned(),
                ..Usage::default()
            })
        };
        group.count += 1;
        group.bytes += p.memory();
        group.peak = group.peak.max(p.memory());
        if baseline.get(pid) == Some(&p.start_time()) && p.cpu_usage().is_finite() {
            group.cpu_pct += p.cpu_usage() / cores as f32;
        }
    }
    Some(Sample {
        elapsed_ms,
        cpu_pct: sys.global_cpu_usage(),
        used: sys.used_memory(),
        total: sys.total_memory(),
        companion,
        others: groups.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_usage_keeps_unrelated_webviews_and_reused_pids_out() {
        let parents = HashMap::from([
            (1, (None, 1)),
            (2, (Some(1), 3)),
            (3, (Some(2), 3)),
            (4, (Some(2), 2)),
            (5, (Some(9), 5)),
            (6, (Some(6), 6)),
        ]);
        assert_eq!(descendants(1, &parents), HashSet::from([1, 2, 3]));
    }

    #[test]
    fn resource_usage_samples_this_process_and_machine() {
        let s = sample().expect("process table");
        assert!(s.elapsed_ms >= 500 && s.total >= s.used);
        assert!(s
            .companion
            .as_ref()
            .is_some_and(|p| p.count >= 1 && p.bytes > 0));
        assert!(s.groups().all(|p| p.cpu_pct.is_finite() && p.cpu_pct >= 0.));
    }
}
