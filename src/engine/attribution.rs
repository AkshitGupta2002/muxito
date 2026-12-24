//! Resource attribution: which Linux processes belong to which tmux pane.
//!
//! tmux does not expose resource usage, so muxito builds the attribution
//! itself from one shared process snapshot per sampling cycle:
//!
//! 1. tmux reports the root PID of every pane (`#{pane_pid}`).
//! 2. Every process is walked up its parent chain until it hits a pane root.
//! 3. Each process is assigned to exactly one pane: the *nearest* pane root in
//!    its ancestor chain. This keeps shared totals deduplicated and handles
//!    nested tmux servers (inner panes win over the outer pane).
//!
//! Limits (by design, documented in the README):
//! * Processes that reparent to init (double-forked daemons), that detach into
//!   their own session, or that are owned by other users are *not* attributed
//!   and are reported as "unattributed".
//! * PID reuse is handled upstream by matching process start times (see
//!   [`crate::collector::procfs::compute_cpu_pct`]).

use std::collections::{HashMap, HashSet};

use crate::collector::procfs::ProcInfo;

/// Hard bound on parent-chain walking (guards against corrupt data / cycles).
const MAX_DEPTH: u8 = 64;

/// Processes attributed to one pane.
#[derive(Debug, Clone, Default)]
pub struct PaneAssignment {
    pub pane_id: String,
    pub root_pid: Option<u32>,
    /// `(pid, depth)` pairs; depth 0 is the pane root. Sorted by depth, pid.
    pub pids: Vec<(u32, u8)>,
    /// True when the pane root PID itself was not present in the snapshot.
    pub root_missing: bool,
}

/// Complete attribution of one process snapshot.
#[derive(Debug, Clone, Default)]
pub struct Attribution {
    pub panes: Vec<PaneAssignment>,
    /// Processes that were skipped because they belong to muxito itself.
    pub excluded_processes: usize,
    /// Processes that are not below any pane root.
    pub unattributed_processes: usize,
}

impl Attribution {
    pub fn pane(&self, pane_id: &str) -> Option<&PaneAssignment> {
        self.panes.iter().find(|p| p.pane_id == pane_id)
    }
}

/// Build the set of PIDs that are `root` or descendants of `root`
/// (used to exclude muxito and its own subprocesses from attribution).
pub fn subtree(procs: &[ProcInfo], root: u32) -> HashSet<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in procs {
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let mut out = HashSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if !out.insert(pid) {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    out
}

/// Attribute every process in `procs` to at most one pane root.
///
/// `roots` contains `(pane_id, pane_pid)` for every pane; panes with a missing
/// PID are kept in the result (with `root_missing` set) so the caller can
/// distinguish "no PID" from "no processes".
pub fn attribute(
    roots: &[(String, Option<u32>)],
    procs: &[ProcInfo],
    excluded: &HashSet<u32>,
) -> Attribution {
    let mut by_pid: HashMap<u32, usize> = HashMap::with_capacity(procs.len());
    for (i, p) in procs.iter().enumerate() {
        by_pid.entry(p.pid).or_insert(i);
    }
    // Root PID -> pane index. If two panes claim the same root PID the first
    // one wins; the second stays empty (cannot happen with a valid tmux).
    let mut root_owner: HashMap<u32, usize> = HashMap::new();
    let mut panes: Vec<PaneAssignment> = roots
        .iter()
        .enumerate()
        .map(|(i, (id, root))| {
            if let Some(r) = root {
                root_owner.entry(*r).or_insert(i);
            }
            PaneAssignment {
                pane_id: id.clone(),
                root_pid: *root,
                pids: Vec::new(),
                root_missing: false,
            }
        })
        .collect();
    let mut excluded_processes = 0usize;
    let mut unattributed_processes = 0usize;

    for p in procs {
        if excluded.contains(&p.pid) {
            excluded_processes += 1;
            continue;
        }
        let mut cur = p.pid;
        let mut depth: u8 = 0;
        let mut owner: Option<usize> = None;
        let mut skipped = false;
        let mut unattributed = false;
        loop {
            if excluded.contains(&cur) {
                skipped = true;
                break;
            }
            if let Some(&pane_idx) = root_owner.get(&cur) {
                owner = Some(pane_idx);
                break;
            }
            if depth >= MAX_DEPTH {
                unattributed = true;
                break;
            }
            let Some(&idx) = by_pid.get(&cur) else {
                unattributed = true;
                break;
            };
            let ppid = procs[idx].ppid;
            if ppid == 0 || ppid == cur {
                unattributed = true;
                break;
            }
            cur = ppid;
            depth = depth.saturating_add(1);
        }
        if skipped {
            excluded_processes += 1;
        } else if let Some(idx) = owner {
            panes[idx].pids.push((p.pid, depth));
        } else if unattributed {
            unattributed_processes += 1;
        }
    }

    for (i, (_, root)) in roots.iter().enumerate() {
        if let Some(r) = root {
            panes[i].root_missing = !by_pid.contains_key(r);
        }
        panes[i].pids.sort_by_key(|(pid, depth)| (*depth, *pid));
    }

    Attribution {
        panes,
        excluded_processes,
        unattributed_processes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, comm: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            comm: comm.to_string(),
            state: 'S',
            utime: 0,
            stime: 0,
            threads: 1,
            start_time: 1000 + pid as u64,
            rss_pages: 10,
        }
    }

    /// tmux server 100 -> pane roots 200 (bash) and 300 (python).
    /// bash 200 -> sleep 201 -> sleep 202
    /// python 300 -> worker 301
    /// init 1 -> orphan 900 (reparented / daemonized)
    fn fixture() -> Vec<ProcInfo> {
        vec![
            proc(1, 0, "systemd"),
            proc(100, 1, "tmux"),
            proc(200, 100, "bash"),
            proc(201, 200, "sleep"),
            proc(202, 201, "sleep"),
            proc(300, 100, "python3"),
            proc(301, 300, "worker"),
            proc(900, 1, "daemon"),
        ]
    }

    #[test]
    fn attributes_descendants_to_pane_roots() {
        let procs = fixture();
        let roots = vec![("%0".to_string(), Some(200)), ("%1".to_string(), Some(300))];
        let a = attribute(&roots, &procs, &HashSet::new());
        let p0 = a.pane("%0").unwrap();
        let p1 = a.pane("%1").unwrap();
        assert_eq!(p0.pids, vec![(200, 0), (201, 1), (202, 2)]);
        assert_eq!(p1.pids, vec![(300, 0), (301, 1)]);
        // tmux server, systemd and the reparented daemon stay unattributed.
        assert_eq!(a.unattributed_processes, 3);
        assert_eq!(a.excluded_processes, 0);
    }

    #[test]
    fn every_process_is_assigned_at_most_once() {
        let procs = fixture();
        let roots = vec![("%0".to_string(), Some(200)), ("%1".to_string(), Some(300))];
        let a = attribute(&roots, &procs, &HashSet::new());
        let mut seen = HashSet::new();
        for pane in &a.panes {
            for (pid, _) in &pane.pids {
                assert!(seen.insert(*pid), "pid {pid} assigned twice");
            }
        }
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn nested_pane_roots_resolve_to_the_nearest_root() {
        // Pane %0 runs an inner tmux server (400) whose pane %1 is 401.
        let procs = vec![
            proc(100, 1, "tmux-outer"),
            proc(400, 100, "tmux-inner"),
            proc(401, 400, "bash"),
            proc(402, 401, "vim"),
        ];
        let roots = vec![("%0".to_string(), Some(400)), ("%1".to_string(), Some(401))];
        let a = attribute(&roots, &procs, &HashSet::new());
        assert_eq!(a.pane("%0").unwrap().pids, vec![(400, 0)]);
        assert_eq!(a.pane("%1").unwrap().pids, vec![(401, 0), (402, 1)]);
        assert_eq!(a.unattributed_processes, 1); // outer server itself
    }

    #[test]
    fn missing_pane_root_is_reported_separately() {
        let procs = fixture();
        // Pane %9 has root 999 which is not in the snapshot (exit race).
        let roots = vec![("%9".to_string(), Some(999))];
        let a = attribute(&roots, &procs, &HashSet::new());
        let p = a.pane("%9").unwrap();
        assert!(p.pids.is_empty());
        assert!(p.root_missing);
    }

    #[test]
    fn pane_without_pid_is_kept_and_empty() {
        let procs = fixture();
        let roots = vec![("%5".to_string(), None)];
        let a = attribute(&roots, &procs, &HashSet::new());
        let p = a.pane("%5").unwrap();
        assert!(p.pids.is_empty());
        assert!(!p.root_missing);
        assert_eq!(a.unattributed_processes, procs.len());
    }

    #[test]
    fn excluded_subtree_is_not_attributed() {
        let procs = vec![
            proc(100, 1, "tmux"),
            proc(200, 100, "bash"),
            proc(201, 200, "muxito"),
            proc(202, 201, "tmux-capture"),
            proc(900, 1, "systemd"),
        ];
        // muxito process tree = 201 and its child 202.
        let excluded = subtree(&procs, 201);
        assert!(excluded.contains(&202));
        let roots = vec![("%0".to_string(), Some(200))];
        let a = attribute(&roots, &procs, &excluded);
        assert_eq!(a.pane("%0").unwrap().pids, vec![(200, 0)]);
        assert_eq!(a.excluded_processes, 2);
    }

    #[test]
    fn parent_cycles_and_missing_roots_terminate() {
        let procs = vec![proc(10, 11, "a"), proc(11, 10, "b")];
        let roots = vec![("%0".to_string(), Some(10))];
        let a = attribute(&roots, &procs, &HashSet::new());
        // 10 matches the root immediately; 11 walks 11 -> 10 and is attributed.
        assert_eq!(a.pane("%0").unwrap().pids, vec![(10, 0), (11, 1)]);

        let roots = vec![("%0".to_string(), Some(12))];
        let a = attribute(&roots, &procs, &HashSet::new());
        assert!(a.pane("%0").unwrap().pids.is_empty());
        assert_eq!(a.unattributed_processes, 2);
    }
}
