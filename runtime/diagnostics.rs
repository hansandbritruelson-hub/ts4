use super::host_wait::HostWaitSnapshot;
use super::sync::{
    VThreadConditionVariableSnapshot, VThreadMutexSnapshot, VThreadRwLockSnapshot,
    VThreadSemaphoreSnapshot,
};
use super::vthread::{VThreadDiagnosticSnapshot, VThreadMailboxSnapshot};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticResourceKind {
    Mutex,
    RwLock,
    ConditionVariable,
    Semaphore,
    Mailbox,
    HostWait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DiagnosticResourceRef {
    pub kind: DiagnosticResourceKind,
    pub id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticResourceSnapshot {
    Mutex(VThreadMutexSnapshot),
    RwLock(VThreadRwLockSnapshot),
    ConditionVariable(VThreadConditionVariableSnapshot),
    Semaphore(VThreadSemaphoreSnapshot),
    Mailbox(VThreadMailboxSnapshot),
    HostWait(HostWaitSnapshot),
}

impl From<VThreadMutexSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: VThreadMutexSnapshot) -> Self {
        Self::Mutex(value)
    }
}

impl From<VThreadRwLockSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: VThreadRwLockSnapshot) -> Self {
        Self::RwLock(value)
    }
}

impl From<VThreadConditionVariableSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: VThreadConditionVariableSnapshot) -> Self {
        Self::ConditionVariable(value)
    }
}

impl From<VThreadSemaphoreSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: VThreadSemaphoreSnapshot) -> Self {
        Self::Semaphore(value)
    }
}

impl From<VThreadMailboxSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: VThreadMailboxSnapshot) -> Self {
        Self::Mailbox(value)
    }
}

impl From<HostWaitSnapshot> for DiagnosticResourceSnapshot {
    fn from(value: HostWaitSnapshot) -> Self {
        Self::HostWait(value)
    }
}

impl DiagnosticResourceSnapshot {
    fn resource_ref(&self) -> DiagnosticResourceRef {
        match self {
            Self::Mutex(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::Mutex,
                id: snapshot.resource_id,
            },
            Self::RwLock(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::RwLock,
                id: snapshot.resource_id,
            },
            Self::ConditionVariable(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::ConditionVariable,
                id: snapshot.resource_id,
            },
            Self::Semaphore(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::Semaphore,
                id: snapshot.resource_id,
            },
            Self::Mailbox(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::Mailbox,
                id: snapshot.resource_id,
            },
            Self::HostWait(snapshot) => DiagnosticResourceRef {
                kind: DiagnosticResourceKind::HostWait,
                id: snapshot.resource_id,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VThreadDiagnosticThresholds {
    pub long_running_work: Duration,
    pub blocked_wait: Duration,
    pub task_queue_backlog: Duration,
    pub task_queue_depth: usize,
    pub microtask_backlog: Duration,
    pub microtask_depth: usize,
    pub overdue_timer: Duration,
}

impl VThreadDiagnosticThresholds {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for VThreadDiagnosticThresholds {
    fn default() -> Self {
        Self {
            long_running_work: Duration::from_millis(250),
            blocked_wait: Duration::from_millis(250),
            task_queue_backlog: Duration::from_millis(250),
            task_queue_depth: 4,
            microtask_backlog: Duration::from_millis(250),
            microtask_depth: 8,
            overdue_timer: Duration::from_millis(100),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadQueueDepths {
    pub task_depth: usize,
    pub microtask_depth: usize,
    pub timer_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VThreadDiagnosticKind {
    LongRunningWork,
    BlockedWait,
    TaskQueueBacklog,
    MicrotaskBacklog,
    TimerBacklog,
    DeadlockCycle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadDiagnostic {
    pub kind: VThreadDiagnosticKind,
    pub vthread_id: usize,
    pub vthread_name: Option<String>,
    pub work_class: Option<&'static str>,
    pub observed_for: Duration,
    pub queue_depths: VThreadQueueDepths,
    pub blocked_on: Option<DiagnosticResourceRef>,
    pub blocking_vthreads: Vec<usize>,
    pub owned_resources: Vec<DiagnosticResourceRef>,
    pub cycle_vthreads: Vec<usize>,
}

pub fn analyze_vthread_diagnostics<V, R>(
    vthreads: V,
    resources: R,
    thresholds: &VThreadDiagnosticThresholds,
) -> Vec<VThreadDiagnostic>
where
    V: IntoIterator<Item = VThreadDiagnosticSnapshot>,
    R: IntoIterator<Item = DiagnosticResourceSnapshot>,
{
    let vthreads = vthreads
        .into_iter()
        .map(|snapshot| (snapshot.id, snapshot))
        .collect::<BTreeMap<_, _>>();
    let resources = resources.into_iter().collect::<Vec<_>>();
    let mut diagnostics = Vec::new();
    let mut blocked_vthreads = BTreeSet::new();
    let mut wait_graph = BTreeMap::<usize, BTreeSet<usize>>::new();
    let mut blocked_wait_ages = BTreeMap::<usize, Duration>::new();

    for resource in &resources {
        let resource_ref = resource.resource_ref();
        match resource {
            DiagnosticResourceSnapshot::Mutex(snapshot) => {
                let blocking_vthreads = snapshot
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.vthread_id)
                    .into_iter()
                    .collect::<Vec<_>>();
                for waiter in &snapshot.waiting {
                    let Some(vthread_id) = waiter.participant.vthread_id else {
                        continue;
                    };
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    blocked_vthreads.insert(vthread_id);
                    blocked_wait_ages
                        .entry(vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    for blocker in &blocking_vthreads {
                        wait_graph.entry(vthread_id).or_default().insert(*blocker);
                    }
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        vthread_id,
                        waiter.participant.vthread_name.clone(),
                        waiter.participant.work_class,
                        waiter.waiting_for,
                        resource_ref,
                        blocking_vthreads.clone(),
                    ));
                }
            }
            DiagnosticResourceSnapshot::RwLock(snapshot) => {
                for waiter in &snapshot.waiting {
                    let Some(vthread_id) = waiter.participant.vthread_id else {
                        continue;
                    };
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    let mut blocking_vthreads = BTreeSet::new();
                    if let Some(writer_id) = snapshot
                        .writer
                        .as_ref()
                        .and_then(|writer| writer.vthread_id)
                    {
                        blocking_vthreads.insert(writer_id);
                    }
                    for reader_id in snapshot
                        .readers
                        .iter()
                        .filter_map(|reader| reader.vthread_id)
                    {
                        blocking_vthreads.insert(reader_id);
                    }
                    blocking_vthreads.remove(&vthread_id);
                    blocked_vthreads.insert(vthread_id);
                    blocked_wait_ages
                        .entry(vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    let blocking_vthreads = blocking_vthreads.into_iter().collect::<Vec<_>>();
                    for blocker in &blocking_vthreads {
                        wait_graph.entry(vthread_id).or_default().insert(*blocker);
                    }
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        vthread_id,
                        waiter.participant.vthread_name.clone(),
                        waiter.participant.work_class,
                        waiter.waiting_for,
                        resource_ref,
                        blocking_vthreads,
                    ));
                }
            }
            DiagnosticResourceSnapshot::ConditionVariable(snapshot) => {
                for waiter in &snapshot.waiting {
                    let Some(vthread_id) = waiter.participant.vthread_id else {
                        continue;
                    };
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    blocked_vthreads.insert(vthread_id);
                    blocked_wait_ages
                        .entry(vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        vthread_id,
                        waiter.participant.vthread_name.clone(),
                        waiter.participant.work_class,
                        waiter.waiting_for,
                        resource_ref,
                        Vec::new(),
                    ));
                }
            }
            DiagnosticResourceSnapshot::Semaphore(snapshot) => {
                for waiter in &snapshot.waiting {
                    let Some(vthread_id) = waiter.participant.vthread_id else {
                        continue;
                    };
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    blocked_vthreads.insert(vthread_id);
                    blocked_wait_ages
                        .entry(vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        vthread_id,
                        waiter.participant.vthread_name.clone(),
                        waiter.participant.work_class,
                        waiter.waiting_for,
                        resource_ref,
                        Vec::new(),
                    ));
                }
            }
            DiagnosticResourceSnapshot::Mailbox(snapshot) => {
                for waiter in &snapshot.pending_receive_waiters {
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    blocked_vthreads.insert(waiter.vthread_id);
                    blocked_wait_ages
                        .entry(waiter.vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        waiter.vthread_id,
                        waiter.vthread_name.clone(),
                        Some(waiter.work_class),
                        waiter.waiting_for,
                        resource_ref,
                        Vec::new(),
                    ));
                }
            }
            DiagnosticResourceSnapshot::HostWait(snapshot) => {
                for waiter in &snapshot.waiting {
                    let Some(vthread_id) = waiter.participant.vthread_id else {
                        continue;
                    };
                    if waiter.waiting_for < thresholds.blocked_wait {
                        continue;
                    }
                    blocked_vthreads.insert(vthread_id);
                    blocked_wait_ages
                        .entry(vthread_id)
                        .and_modify(|age| *age = (*age).max(waiter.waiting_for))
                        .or_insert(waiter.waiting_for);
                    diagnostics.push(build_wait_diagnostic(
                        &vthreads,
                        &resources,
                        vthread_id,
                        waiter.participant.vthread_name.clone(),
                        waiter
                            .participant
                            .work_class
                            .or(Some(snapshot.site.kind.default_work_class())),
                        waiter.waiting_for,
                        resource_ref,
                        Vec::new(),
                    ));
                }
            }
        }
    }

    for snapshot in vthreads.values() {
        if !blocked_vthreads.contains(&snapshot.id)
            && snapshot
                .current_work_for
                .is_some_and(|observed_for| observed_for >= thresholds.long_running_work)
        {
            diagnostics.push(VThreadDiagnostic {
                kind: VThreadDiagnosticKind::LongRunningWork,
                vthread_id: snapshot.id,
                vthread_name: snapshot.name.clone(),
                work_class: snapshot.current_work_class,
                observed_for: snapshot.current_work_for.unwrap_or_default(),
                queue_depths: queue_depths(snapshot),
                blocked_on: None,
                blocking_vthreads: Vec::new(),
                owned_resources: owned_resources_for(snapshot.id, &resources),
                cycle_vthreads: Vec::new(),
            });
        }

        if snapshot.queues.task_depth >= thresholds.task_queue_depth
            && snapshot
                .queues
                .oldest_task_wait
                .is_some_and(|wait| wait >= thresholds.task_queue_backlog)
        {
            diagnostics.push(VThreadDiagnostic {
                kind: VThreadDiagnosticKind::TaskQueueBacklog,
                vthread_id: snapshot.id,
                vthread_name: snapshot.name.clone(),
                work_class: snapshot.current_work_class,
                observed_for: snapshot.queues.oldest_task_wait.unwrap_or_default(),
                queue_depths: queue_depths(snapshot),
                blocked_on: None,
                blocking_vthreads: Vec::new(),
                owned_resources: owned_resources_for(snapshot.id, &resources),
                cycle_vthreads: Vec::new(),
            });
        }

        if snapshot.queues.microtask_depth >= thresholds.microtask_depth
            && snapshot
                .queues
                .oldest_microtask_wait
                .is_some_and(|wait| wait >= thresholds.microtask_backlog)
        {
            diagnostics.push(VThreadDiagnostic {
                kind: VThreadDiagnosticKind::MicrotaskBacklog,
                vthread_id: snapshot.id,
                vthread_name: snapshot.name.clone(),
                work_class: snapshot.current_work_class,
                observed_for: snapshot.queues.oldest_microtask_wait.unwrap_or_default(),
                queue_depths: queue_depths(snapshot),
                blocked_on: None,
                blocking_vthreads: Vec::new(),
                owned_resources: owned_resources_for(snapshot.id, &resources),
                cycle_vthreads: Vec::new(),
            });
        }

        if snapshot
            .queues
            .oldest_overdue_timer_wait
            .is_some_and(|wait| wait >= thresholds.overdue_timer)
        {
            diagnostics.push(VThreadDiagnostic {
                kind: VThreadDiagnosticKind::TimerBacklog,
                vthread_id: snapshot.id,
                vthread_name: snapshot.name.clone(),
                work_class: snapshot.current_work_class,
                observed_for: snapshot
                    .queues
                    .oldest_overdue_timer_wait
                    .unwrap_or_default(),
                queue_depths: queue_depths(snapshot),
                blocked_on: None,
                blocking_vthreads: Vec::new(),
                owned_resources: owned_resources_for(snapshot.id, &resources),
                cycle_vthreads: Vec::new(),
            });
        }
    }

    for component in strongly_connected_components(&wait_graph) {
        if component.len() < 2 {
            continue;
        }
        let observed_for = component
            .iter()
            .filter_map(|vthread_id| blocked_wait_ages.get(vthread_id).copied())
            .min()
            .unwrap_or_default();
        let primary = component[0];
        diagnostics.push(VThreadDiagnostic {
            kind: VThreadDiagnosticKind::DeadlockCycle,
            vthread_id: primary,
            vthread_name: vthreads
                .get(&primary)
                .and_then(|snapshot| snapshot.name.clone()),
            work_class: vthreads
                .get(&primary)
                .and_then(|snapshot| snapshot.current_work_class),
            observed_for,
            queue_depths: vthreads.get(&primary).map(queue_depths).unwrap_or_default(),
            blocked_on: None,
            blocking_vthreads: component.clone(),
            owned_resources: component
                .iter()
                .flat_map(|vthread_id| owned_resources_for(*vthread_id, &resources))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            cycle_vthreads: component,
        });
    }

    diagnostics.sort_by_key(|diagnostic| (diagnostic.kind, diagnostic.vthread_id));
    diagnostics
}

fn build_wait_diagnostic(
    vthreads: &BTreeMap<usize, VThreadDiagnosticSnapshot>,
    resources: &[DiagnosticResourceSnapshot],
    vthread_id: usize,
    fallback_name: Option<String>,
    fallback_work_class: Option<&'static str>,
    observed_for: Duration,
    blocked_on: DiagnosticResourceRef,
    blocking_vthreads: Vec<usize>,
) -> VThreadDiagnostic {
    let snapshot = vthreads.get(&vthread_id);
    VThreadDiagnostic {
        kind: VThreadDiagnosticKind::BlockedWait,
        vthread_id,
        vthread_name: snapshot
            .and_then(|snapshot| snapshot.name.clone())
            .or(fallback_name),
        work_class: snapshot
            .and_then(|snapshot| snapshot.current_work_class)
            .or(fallback_work_class),
        observed_for,
        queue_depths: snapshot.map(queue_depths).unwrap_or_default(),
        blocked_on: Some(blocked_on),
        blocking_vthreads,
        owned_resources: owned_resources_for(vthread_id, resources),
        cycle_vthreads: Vec::new(),
    }
}

fn queue_depths(snapshot: &VThreadDiagnosticSnapshot) -> VThreadQueueDepths {
    VThreadQueueDepths {
        task_depth: snapshot.queues.task_depth,
        microtask_depth: snapshot.queues.microtask_depth,
        timer_depth: snapshot.queues.timer_depth,
    }
}

fn owned_resources_for(
    vthread_id: usize,
    resources: &[DiagnosticResourceSnapshot],
) -> Vec<DiagnosticResourceRef> {
    let mut owned = BTreeSet::new();
    for resource in resources {
        match resource {
            DiagnosticResourceSnapshot::Mutex(snapshot) => {
                if snapshot
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.vthread_id)
                    .is_some_and(|owner_id| owner_id == vthread_id)
                {
                    owned.insert(resource.resource_ref());
                }
            }
            DiagnosticResourceSnapshot::RwLock(snapshot) => {
                let writer_matches = snapshot
                    .writer
                    .as_ref()
                    .and_then(|writer| writer.vthread_id)
                    .is_some_and(|writer_id| writer_id == vthread_id);
                let reader_matches = snapshot
                    .readers
                    .iter()
                    .filter_map(|reader| reader.vthread_id)
                    .any(|reader_id| reader_id == vthread_id);
                if writer_matches || reader_matches {
                    owned.insert(resource.resource_ref());
                }
            }
            DiagnosticResourceSnapshot::ConditionVariable(_)
            | DiagnosticResourceSnapshot::Semaphore(_)
            | DiagnosticResourceSnapshot::Mailbox(_) => {}
            DiagnosticResourceSnapshot::HostWait(snapshot) => {
                if snapshot
                    .owner
                    .vthread_id
                    .is_some_and(|owner_id| owner_id == vthread_id)
                {
                    owned.insert(resource.resource_ref());
                }
            }
        }
    }
    owned.into_iter().collect()
}

fn strongly_connected_components(graph: &BTreeMap<usize, BTreeSet<usize>>) -> Vec<Vec<usize>> {
    fn strong_connect(
        node: usize,
        graph: &BTreeMap<usize, BTreeSet<usize>>,
        index: &mut usize,
        stack: &mut Vec<usize>,
        on_stack: &mut BTreeSet<usize>,
        node_index: &mut BTreeMap<usize, usize>,
        low_link: &mut BTreeMap<usize, usize>,
        components: &mut Vec<Vec<usize>>,
    ) {
        node_index.insert(node, *index);
        low_link.insert(node, *index);
        *index += 1;
        stack.push(node);
        on_stack.insert(node);

        if let Some(neighbors) = graph.get(&node) {
            for neighbor in neighbors {
                if !node_index.contains_key(neighbor) {
                    strong_connect(
                        *neighbor, graph, index, stack, on_stack, node_index, low_link, components,
                    );
                    let candidate = low_link[neighbor];
                    let entry = low_link
                        .get_mut(&node)
                        .expect("low-link entry should exist for the current node");
                    *entry = (*entry).min(candidate);
                } else if on_stack.contains(neighbor) {
                    let candidate = node_index[neighbor];
                    let entry = low_link
                        .get_mut(&node)
                        .expect("low-link entry should exist for the current node");
                    *entry = (*entry).min(candidate);
                }
            }
        }

        if node_index[&node] == low_link[&node] {
            let mut component = Vec::new();
            while let Some(member) = stack.pop() {
                on_stack.remove(&member);
                component.push(member);
                if member == node {
                    break;
                }
            }
            component.sort_unstable();
            components.push(component);
        }
    }

    let mut index = 0usize;
    let mut stack = Vec::new();
    let mut on_stack = BTreeSet::new();
    let mut node_index = BTreeMap::new();
    let mut low_link = BTreeMap::new();
    let mut components = Vec::new();
    let mut nodes = graph.keys().copied().collect::<BTreeSet<_>>();
    for neighbors in graph.values() {
        nodes.extend(neighbors.iter().copied());
    }
    for node in nodes {
        if !node_index.contains_key(&node) {
            strong_connect(
                node,
                graph,
                &mut index,
                &mut stack,
                &mut on_stack,
                &mut node_index,
                &mut low_link,
                &mut components,
            );
        }
    }
    components
}
