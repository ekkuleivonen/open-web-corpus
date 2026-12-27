use std::time::Instant;

use owc_control::{
    Contribution,
    reports::{CpuUsage, MemoryUsage, Usage},
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, get_current_pid};

pub(super) fn read() -> Option<(u64, u64)> {
    let mut system = System::new().ok()?;
    let pid = get_current_pid().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks(),
    );
    let process = system.process(pid)?;
    Some((process.accumulated_cpu_time(), process.memory()))
}

#[derive(Default)]
pub(super) struct Totals {
    previous: Option<(Instant, u64)>,
    cpu_ms: u64,
    millicore_ms: u64,
    cpu_elapsed: u64,
    resident_ms: u128,
    contributed_ms: u128,
    memory_elapsed: u64,
}

impl Totals {
    pub(super) fn interrupted(&mut self) {
        self.previous = None;
    }

    pub(super) fn observe(
        &mut self,
        at: Instant,
        reading: Option<(u64, u64)>,
        contribution: &Contribution,
    ) {
        let Some((cpu, resident)) = reading else {
            return self.interrupted();
        };
        let Some((before, previous)) = self.previous.replace((at, cpu)) else {
            return;
        };
        let elapsed = at.duration_since(before).as_millis();
        if !(1..=120_000).contains(&elapsed) {
            return;
        }
        if let Some(millicores) = contribution.cpu_millicores
            && let Some(delta) = cpu.checked_sub(previous)
        {
            self.cpu_ms += delta;
            self.millicore_ms += millicores * elapsed as u64;
            self.cpu_elapsed += elapsed as u64;
        }
        if let Some(memory) = contribution.memory_bytes {
            self.resident_ms += u128::from(resident) * elapsed;
            self.contributed_ms += u128::from(memory) * elapsed;
            self.memory_elapsed += elapsed as u64;
        }
    }

    pub(super) fn take(&mut self, stored_bytes: u64) -> Usage {
        let totals = std::mem::take(self);
        self.previous = totals.previous;
        Usage {
            cpu: (totals.cpu_elapsed > 0).then_some(CpuUsage {
                elapsed_ms: totals.cpu_elapsed,
                cpu_ms: totals.cpu_ms,
                contributed_millicore_ms: totals.millicore_ms,
            }),
            memory: (totals.memory_elapsed > 0).then(|| MemoryUsage {
                elapsed_ms: totals.memory_elapsed,
                resident_bytes: (totals.resident_ms / u128::from(totals.memory_elapsed)) as u64,
                contributed_bytes: (totals.contributed_ms / u128::from(totals.memory_elapsed))
                    as u64,
            }),
            stored_bytes,
        }
    }
}
