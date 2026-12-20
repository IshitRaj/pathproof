use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::automata::alphabet::{Alphabet, MAX_PATH_BYTE, MIN_PATH_BYTE};
use crate::automata::{Dfa, compile_ruleset};
use crate::error::Result;
use crate::pattern::RuleSet;

/// Default maximum number of live DFA states exported in a single JSON graph payload.
pub const MAX_GRAPH_NODES: usize = 35;

/// Single reachable, co-reachable state in an exported [`DfaGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    /// Compact 0-indexed node ID within the exported graph.
    pub id: usize,
    /// Original state index in the underlying compiled [`Dfa`].
    pub dfa_state: usize,
    /// Shortest transition distance from the start state.
    pub depth: usize,
    /// Whether this node is the DFA start state.
    pub is_start: bool,
    /// Whether this node is an accepting state.
    pub is_accepting: bool,
    /// Whether this node lies on the shortest canonical witness path.
    pub on_witness_path: bool,
}

/// Merged deterministic transition between two exported [`GraphNode`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    /// Source node ID (matching [`GraphNode::id`]).
    pub from: usize,
    /// Destination node ID (matching [`GraphNode::id`]).
    pub to: usize,
    /// Human-readable transition label derived from compressed [`Alphabet`] classes.
    pub label: String,
    /// Compressed alphabet class IDs grouped into this edge (sorted ascending).
    pub class_ids: Vec<usize>,
    /// Whether this edge lies on the shortest canonical witness path.
    pub on_witness_path: bool,
    /// Canonical witness character traversed along this edge, if `on_witness_path` is `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness_char: Option<String>,
}

/// Compact, JSON-serializable representation of a trimmed DFA suitable for SVG visualization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfaGraph {
    /// Start node ID (`Some(0)` when non-empty and `max_nodes > 0`, `None` otherwise).
    pub start: Option<usize>,
    /// Exported trimmed nodes in deterministic BFS order (at most `max_nodes`).
    pub nodes: Vec<GraphNode>,
    /// Exported merged edges sorted deterministically by `(from, to)`.
    pub edges: Vec<GraphEdge>,
    /// Shortest canonical witness accepted by this DFA, if the language is non-empty.
    pub shortest_witness: Option<String>,
    /// Total state count of the underlying compiled DFA (including dead/sink states).
    pub total_dfa_states: usize,
    /// Total number of reachable states on paths to accepting states before truncation.
    pub total_live_states: usize,
    /// Node cap applied while exporting this graph.
    pub max_nodes: usize,
    /// `true` when `total_live_states > max_nodes` and the exported subgraph was capped.
    pub truncated: bool,
}

/// Compiles a single [`RuleSet`] under `max_states` and exports its effective excluded-file
/// automaton as a bounded [`DfaGraph`].
///
/// `max_nodes` is clamped to [`MAX_GRAPH_NODES`] (35) per SPEC §7 so exported graphs always
/// stay compact for SVG rendering.
pub fn export_ruleset_graph(
    rules: &RuleSet,
    max_states: usize,
    max_nodes: usize,
) -> Result<DfaGraph> {
    let alphabet = Alphabet::from_rulesets(&[rules]);
    let compiled = compile_ruleset(rules, &alphabet, max_states)?;
    Ok(export_dfa_graph(
        &compiled.excluded_files,
        &alphabet,
        max_nodes,
    ))
}

/// Exports the trimmed (reachable and co-reachable) subgraph of `dfa` over `alphabet`,
/// capped at `max_nodes.min(MAX_GRAPH_NODES)` states with shortest-witness nodes and edges
/// highlighted.
///
/// Guarantees deterministic node IDs, deterministic `(from, to)` edge ordering, and
/// human-readable transition labels built from `alphabet`'s equivalence classes.
#[must_use]
pub fn export_dfa_graph(dfa: &Dfa, alphabet: &Alphabet, max_nodes: usize) -> DfaGraph {
    let max_nodes = max_nodes.min(MAX_GRAPH_NODES);
    let state_count = dfa.state_count();
    let start = dfa.start();

    if state_count == 0 || start >= state_count || !dfa.alphabet().is_compatible_with(alphabet) {
        return empty_graph(state_count, 0, max_nodes, false, None);
    }

    // 1. Forward BFS in deterministic class-ID order to compute distances and shortest witness.
    let bfs = forward_bfs(dfa, alphabet.num_classes());

    // 2. Reverse BFS from reachable accepting states to isolate states on accepting paths.
    let co_reachable = compute_live_co_reachable(dfa, &bfs.dist);
    let live_states: Vec<usize> = bfs
        .discovery_order
        .iter()
        .copied()
        .filter(|&state| co_reachable[state])
        .collect();

    let total_live_states = live_states.len();
    if total_live_states == 0 {
        return empty_graph(state_count, 0, max_nodes, false, None);
    }

    // 3. Reconstruct shortest canonical witness path (identical to automata::bfs::shortest_witness).
    let witness = reconstruct_witness(start, bfs.first_accepting, &bfs.parent, alphabet);
    let truncated = total_live_states > max_nodes;

    if max_nodes == 0 {
        return empty_graph(
            state_count,
            total_live_states,
            max_nodes,
            true,
            witness.path,
        );
    }

    // 4. Select up to `max_nodes` live states, preserving the shortest witness path first.
    let selected_states = select_states(
        state_count,
        &live_states,
        &witness.states,
        max_nodes,
        truncated,
    );

    let mut dfa_to_node = vec![None; state_count];
    for (node_id, &dfa_state) in selected_states.iter().enumerate() {
        dfa_to_node[dfa_state] = Some(node_id);
    }

    // 5. Build deterministic node list.
    let nodes: Vec<GraphNode> = selected_states
        .iter()
        .enumerate()
        .map(|(node_id, &dfa_state)| GraphNode {
            id: node_id,
            dfa_state,
            depth: bfs.dist[dfa_state].unwrap_or(0),
            is_start: dfa_state == start,
            is_accepting: dfa.is_accepting(dfa_state),
            on_witness_path: witness.state_set.contains(&dfa_state),
        })
        .collect();

    // 6. Build merged, deterministically ordered edges with readable class labels.
    let (class_bytes, all_valid_bytes) = collect_alphabet_bytes(alphabet);
    let edges = build_merged_edges(
        dfa,
        &selected_states,
        &dfa_to_node,
        &witness.edge_bytes,
        &class_bytes,
        &all_valid_bytes,
    );

    let start_node = dfa_to_node.get(start).copied().flatten();

    DfaGraph {
        start: start_node,
        nodes,
        edges,
        shortest_witness: witness.path,
        total_dfa_states: state_count,
        total_live_states,
        max_nodes,
        truncated,
    }
}

struct ForwardBfs {
    dist: Vec<Option<usize>>,
    parent: Vec<Option<(usize, usize)>>,
    discovery_order: Vec<usize>,
    first_accepting: Option<usize>,
}

struct WitnessPath {
    path: Option<String>,
    states: Vec<usize>,
    state_set: HashSet<usize>,
    edge_bytes: HashMap<(usize, usize), u8>,
}

fn empty_graph(
    total_dfa_states: usize,
    total_live_states: usize,
    max_nodes: usize,
    truncated: bool,
    shortest_witness: Option<String>,
) -> DfaGraph {
    DfaGraph {
        start: None,
        nodes: Vec::new(),
        edges: Vec::new(),
        shortest_witness,
        total_dfa_states,
        total_live_states,
        max_nodes,
        truncated,
    }
}

fn forward_bfs(dfa: &Dfa, num_classes: usize) -> ForwardBfs {
    let state_count = dfa.state_count();
    let start = dfa.start();

    let mut dist: Vec<Option<usize>> = vec![None; state_count];
    let mut parent = vec![None; state_count];
    let mut discovery_order = Vec::new();
    let mut queue = VecDeque::new();
    let mut first_accepting = dfa.is_accepting(start).then_some(start);

    dist[start] = Some(0);
    discovery_order.push(start);
    queue.push_back(start);

    while let Some(state) = queue.pop_front() {
        let next_dist = dist[state].unwrap_or(0).saturating_add(1);

        for class_id in 0..num_classes {
            let Some(next) = dfa.transition(state, class_id) else {
                continue;
            };
            if next >= state_count || dist[next].is_some() {
                continue;
            }

            dist[next] = Some(next_dist);
            parent[next] = Some((state, class_id));
            discovery_order.push(next);

            if first_accepting.is_none() && dfa.is_accepting(next) {
                first_accepting = Some(next);
            }

            queue.push_back(next);
        }
    }

    ForwardBfs {
        dist,
        parent,
        discovery_order,
        first_accepting,
    }
}

fn compute_live_co_reachable(dfa: &Dfa, dist: &[Option<usize>]) -> Vec<bool> {
    let state_count = dfa.state_count();
    let num_classes = dfa.num_classes();
    let mut rev_adj = vec![Vec::new(); state_count];

    for (state, depth) in dist.iter().enumerate() {
        if depth.is_none() {
            continue;
        }
        for class_id in 0..num_classes {
            let Some(next) = dfa.transition(state, class_id) else {
                continue;
            };
            if next < state_count && dist[next].is_some() {
                rev_adj[next].push(state);
            }
        }
    }

    let mut co_reachable = vec![false; state_count];
    let mut queue = VecDeque::new();

    for (state, depth) in dist.iter().enumerate() {
        if depth.is_some() && dfa.is_accepting(state) {
            co_reachable[state] = true;
            queue.push_back(state);
        }
    }

    while let Some(state) = queue.pop_front() {
        for &prev in &rev_adj[state] {
            if !co_reachable[prev] {
                co_reachable[prev] = true;
                queue.push_back(prev);
            }
        }
    }

    co_reachable
}

fn reconstruct_witness(
    start: usize,
    first_accepting: Option<usize>,
    parent: &[Option<(usize, usize)>],
    alphabet: &Alphabet,
) -> WitnessPath {
    let Some(accept) = first_accepting else {
        return WitnessPath {
            path: None,
            states: Vec::new(),
            state_set: HashSet::new(),
            edge_bytes: HashMap::new(),
        };
    };

    let mut rev_states = vec![accept];
    let mut rev_steps = Vec::new();
    let mut cur = accept;

    while cur != start {
        let Some((prev, class_id)) = parent.get(cur).copied().flatten() else {
            return WitnessPath {
                path: None,
                states: Vec::new(),
                state_set: HashSet::new(),
                edge_bytes: HashMap::new(),
            };
        };
        let Some(rep) = alphabet.representative(class_id) else {
            return WitnessPath {
                path: None,
                states: Vec::new(),
                state_set: HashSet::new(),
                edge_bytes: HashMap::new(),
            };
        };
        rev_steps.push((prev, cur, rep));
        rev_states.push(prev);
        cur = prev;
    }

    rev_states.reverse();
    rev_steps.reverse();

    let bytes: Vec<u8> = rev_steps.iter().map(|&(_, _, rep)| rep).collect();
    let path = String::from_utf8(bytes).ok();
    let state_set: HashSet<usize> = rev_states.iter().copied().collect();
    let mut edge_bytes = HashMap::with_capacity(rev_steps.len());
    for (from, to, rep) in rev_steps {
        edge_bytes.entry((from, to)).or_insert(rep);
    }

    WitnessPath {
        path,
        states: rev_states,
        state_set,
        edge_bytes,
    }
}

fn select_states(
    state_count: usize,
    live_states: &[usize],
    witness_states: &[usize],
    max_nodes: usize,
    truncated: bool,
) -> Vec<usize> {
    if !truncated {
        return live_states.to_vec();
    }

    let mut chosen = vec![false; state_count];
    let mut count = 0usize;

    // Prioritize shortest-witness states so the counterexample path remains visible when truncated.
    for &state in witness_states {
        if count >= max_nodes {
            break;
        }
        if let Some(slot) = chosen.get_mut(state) {
            if !*slot {
                *slot = true;
                count += 1;
            }
        }
    }

    // Fill remaining slots with live states in deterministic BFS order.
    for &state in live_states {
        if count >= max_nodes {
            break;
        }
        if let Some(slot) = chosen.get_mut(state) {
            if !*slot {
                *slot = true;
                count += 1;
            }
        }
    }

    // Emit chosen states in deterministic BFS discovery order (guaranteeing start is node 0).
    live_states
        .iter()
        .copied()
        .filter(|&state| chosen[state])
        .collect()
}

fn collect_alphabet_bytes(alphabet: &Alphabet) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut class_bytes = vec![Vec::new(); alphabet.num_classes()];
    let mut all_valid_bytes = Vec::new();

    for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
        if let Some(class_id) = alphabet.class_of(byte) {
            all_valid_bytes.push(byte);
            if let Some(bucket) = class_bytes.get_mut(class_id) {
                bucket.push(byte);
            }
        }
    }

    (class_bytes, all_valid_bytes)
}

fn build_merged_edges(
    dfa: &Dfa,
    selected_states: &[usize],
    dfa_to_node: &[Option<usize>],
    witness_edge_bytes: &HashMap<(usize, usize), u8>,
    class_bytes: &[Vec<u8>],
    all_valid_bytes: &[u8],
) -> Vec<GraphEdge> {
    let num_classes = dfa.num_classes();
    let mut edges = Vec::new();

    for (from_id, &from_state) in selected_states.iter().enumerate() {
        let mut grouped: BTreeMap<usize, Vec<usize>> = BTreeMap::new();

        for class_id in 0..num_classes {
            let Some(to_state) = dfa.transition(from_state, class_id) else {
                continue;
            };
            let Some(to_id) = dfa_to_node.get(to_state).copied().flatten() else {
                continue;
            };
            grouped.entry(to_id).or_default().push(class_id);
        }

        for (to_id, class_ids) in grouped {
            let to_state = selected_states[to_id];
            let label = format_transition_label(&class_ids, class_bytes, all_valid_bytes);
            let witness_byte = witness_edge_bytes.get(&(from_state, to_state)).copied();

            edges.push(GraphEdge {
                from: from_id,
                to: to_id,
                label,
                class_ids,
                on_witness_path: witness_byte.is_some(),
                witness_char: witness_byte.map(format_single_byte),
            });
        }
    }

    edges
}

fn format_transition_label(
    class_ids: &[usize],
    class_bytes: &[Vec<u8>],
    all_valid_bytes: &[u8],
) -> String {
    let mut present = [false; 256];
    let mut included = Vec::new();

    for &class_id in class_ids {
        if let Some(bytes) = class_bytes.get(class_id) {
            for &byte in bytes {
                if !present[usize::from(byte)] {
                    present[usize::from(byte)] = true;
                    included.push(byte);
                }
            }
        }
    }
    included.sort_unstable();

    if included.is_empty() {
        return "∅".to_owned();
    }

    let excluded: Vec<u8> = all_valid_bytes
        .iter()
        .copied()
        .filter(|&byte| !present[usize::from(byte)])
        .collect();

    if excluded.is_empty() {
        return "any".to_owned();
    }

    if included.len() == 1 {
        return format_single_byte(included[0]);
    }

    let positive = format!("[{}]", format_byte_ranges(&included));
    let negated = format!("[^{}]", format_byte_ranges(&excluded));

    if excluded.len() < included.len() && negated.len() <= positive.len() {
        negated
    } else {
        positive
    }
}

fn format_single_byte(byte: u8) -> String {
    if byte == b' ' {
        "' '".to_owned()
    } else {
        char::from(byte).to_string()
    }
}

fn format_byte_ranges(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut idx = 0usize;

    while idx < bytes.len() {
        let start = bytes[idx];

        // Keep space standalone so it never merges into a confusing ASCII range like ` -!`.
        if start == b' ' {
            out.push_str("\\s");
            idx += 1;
            continue;
        }

        let mut end = start;
        while idx + 1 < bytes.len() && bytes[idx + 1] == end.saturating_add(1) {
            idx += 1;
            end = bytes[idx];
        }

        let run_len = usize::from(end.saturating_sub(start)) + 1;
        if run_len >= 3 {
            push_bracket_char(&mut out, start);
            out.push('-');
            push_bracket_char(&mut out, end);
        } else {
            for byte in start..=end {
                push_bracket_char(&mut out, byte);
            }
        }

        idx += 1;
    }

    out
}

fn push_bracket_char(out: &mut String, byte: u8) {
    match byte {
        b'\\' => out.push_str("\\\\"),
        b']' => out.push_str("\\]"),
        b'-' => out.push_str("\\-"),
        b'^' => out.push_str("\\^"),
        _ => out.push(char::from(byte)),
    }
}

#[cfg(test)]
mod tests {
    use crate::DEFAULT_MAX_STATES;
    use crate::automata::{Alphabet, Dfa, compile_ruleset};
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{MAX_GRAPH_NODES, export_dfa_graph, export_ruleset_graph};

    fn must_ok<T, E: std::fmt::Display>(res: std::result::Result<T, E>) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("unexpected error: {err}"),
        }
    }

    fn must_some<T>(opt: Option<T>, msg: &str) -> T {
        match opt {
            Some(val) => val,
            None => panic!("expected Some: {msg}"),
        }
    }

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        must_ok(RuleSet::parse(input, dialect, ParseOptions::default()))
    }

    #[test]
    fn empty_dfa_exports_empty_non_truncated_graph() {
        let rules = parse("", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let empty = Dfa::empty(&alpha);

        let graph = export_dfa_graph(&empty, &alpha, MAX_GRAPH_NODES);
        assert_eq!(graph.start, None);
        assert!(graph.nodes.is_empty());
        assert!(graph.edges.is_empty());
        assert_eq!(graph.shortest_witness, None);
        assert_eq!(graph.total_live_states, 0);
        assert!(!graph.truncated);
    }

    #[test]
    fn exports_docker_leak_difference_graph_with_readable_labels_and_witness_highlight() {
        let git = parse(".env\n", Dialect::GitIgnore);
        let docker = parse(".env\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&git, &docker]);

        let git_dfa = must_ok(compile_ruleset(&git, &alpha, DEFAULT_MAX_STATES));
        let docker_dfa = must_ok(compile_ruleset(&docker, &alpha, DEFAULT_MAX_STATES));
        let only_git = must_ok(
            git_dfa
                .excluded_files
                .difference(&docker_dfa.excluded_files, DEFAULT_MAX_STATES),
        );

        let graph = export_dfa_graph(&only_git, &alpha, MAX_GRAPH_NODES);

        assert_eq!(graph.start, Some(0));
        assert_eq!(graph.shortest_witness.as_deref(), Some("a/.env"));
        assert!(!graph.truncated);
        assert!(graph.nodes.len() <= MAX_GRAPH_NODES);
        assert!(graph.nodes[0].is_start);
        assert!(graph.nodes[0].on_witness_path);
        assert!(
            graph
                .nodes
                .iter()
                .any(|n| n.is_accepting && n.on_witness_path)
        );

        // Walk highlighted witness edges from start to accepting state and verify they spell "a/.env".
        let witness_edges: Vec<_> = graph.edges.iter().filter(|e| e.on_witness_path).collect();
        assert_eq!(witness_edges.len(), "a/.env".len());

        let mut cur = 0usize;
        let mut spelled = String::new();
        for _ in 0..witness_edges.len() {
            let edge = must_some(
                witness_edges.iter().find(|e| e.from == cur),
                "missing next witness edge",
            );
            spelled.push_str(must_some(edge.witness_char.as_deref(), "witness_char"));
            cur = edge.to;
        }
        assert_eq!(spelled, "a/.env");
        assert!(graph.nodes[cur].is_accepting);

        // Transition labels are readable alphabet summaries, never raw byte dumps.
        assert!(graph.edges.iter().any(|e| e.label == "/"));
        assert!(graph.edges.iter().any(|e| e.label == "."));
        assert!(graph.edges.iter().any(|e| e.label == "e"));
        assert!(graph.edges.iter().all(|e| !e.label.is_empty()));
    }

    #[test]
    fn enforces_max_nodes_truncation_cap_and_determinism() {
        // 20-char literal creates 21 live states (start + 20 transitions).
        let rules = parse("abcdefghijklmnopqrst\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let compiled = must_ok(compile_ruleset(&rules, &alpha, DEFAULT_MAX_STATES));

        let capped = export_dfa_graph(&compiled.excluded_files, &alpha, 5);
        assert!(capped.truncated);
        assert_eq!(capped.total_live_states, 21);
        assert_eq!(capped.nodes.len(), 5);
        assert_eq!(capped.max_nodes, 5);
        assert_eq!(capped.start, Some(0));
        assert_eq!(
            capped.shortest_witness.as_deref(),
            Some("abcdefghijklmnopqrst")
        );

        // Every edge endpoint stays strictly within exported nodes and sorted by (from, to).
        for edge in &capped.edges {
            assert!(edge.from < capped.nodes.len());
            assert!(edge.to < capped.nodes.len());
        }
        for pair in capped.edges.windows(2) {
            assert!((pair[0].from, pair[0].to) < (pair[1].from, pair[1].to));
        }

        // Determinism across repeated runs.
        let capped_again = export_dfa_graph(&compiled.excluded_files, &alpha, 5);
        assert_eq!(capped, capped_again);

        // max_nodes == 0 degrades gracefully without panicking.
        let zero_cap = export_dfa_graph(&compiled.excluded_files, &alpha, 0);
        assert!(zero_cap.truncated);
        assert_eq!(zero_cap.start, None);
        assert!(zero_cap.nodes.is_empty());
        assert!(zero_cap.edges.is_empty());
        assert_eq!(zero_cap.total_live_states, 21);
    }

    #[test]
    fn formats_character_class_and_negated_labels_readably() {
        let rules = parse("[a-z]/[0-9]\n", Dialect::Glob);
        let graph = must_ok(export_ruleset_graph(
            &rules,
            DEFAULT_MAX_STATES,
            MAX_GRAPH_NODES,
        ));

        let labels: Vec<&str> = graph.edges.iter().map(|e| e.label.as_str()).collect();
        assert!(labels.contains(&"[a-z]"), "labels: {labels:?}");
        assert!(labels.contains(&"/"), "labels: {labels:?}");
        assert!(labels.contains(&"[0-9]"), "labels: {labels:?}");
    }

    #[test]
    fn export_ruleset_graph_enforces_state_budget() {
        let rules = parse("src/**/mod.rs\n", Dialect::Glob);
        let err = export_ruleset_graph(&rules, 2, MAX_GRAPH_NODES);
        assert!(matches!(
            err,
            Err(PathProofError::StateBudgetExceeded { limit: 2 })
        ));
    }

    #[test]
    fn clamps_requested_max_nodes_to_spec_ceiling() {
        // 40-char literal creates 41 live states (start + 40 transitions), exceeding MAX_GRAPH_NODES (35).
        let long_path = "a".repeat(40);
        let rules = parse(&format!("{long_path}\n"), Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let compiled = must_ok(compile_ruleset(&rules, &alpha, DEFAULT_MAX_STATES));

        let direct = export_dfa_graph(&compiled.excluded_files, &alpha, 100);
        assert!(direct.truncated);
        assert_eq!(direct.total_live_states, 41);
        assert_eq!(direct.max_nodes, MAX_GRAPH_NODES);
        assert_eq!(direct.nodes.len(), MAX_GRAPH_NODES);

        let via_ruleset = must_ok(export_ruleset_graph(&rules, DEFAULT_MAX_STATES, 100));
        assert_eq!(via_ruleset, direct);
    }
}
