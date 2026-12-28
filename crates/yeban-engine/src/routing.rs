//! ⭐ **实时路由计划**（任务单 `#154`）：把 `RoutingGraph` 投影成"每个可渲染节点

use std::collections::BTreeMap;

use yeban_dsp::math::db_to_gain;
use yeban_model::{EntityId, RoutingGraph, RoutingKind};

use crate::snapshot::TrackParams;
use crate::synth::MAX_TRACK_SLOTS;

/// 一条出边在实时侧的形态：目的地 + **线性**增益 ＋ ⭐ **边的身份**。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteTarget {
    destination: EntityId,
    gain: f32,
    edge: Option<EntityId>,
    source_lane: Option<u8>,
}

impl RouteTarget {
    /// 目的地节点身份。
    #[must_use]
    pub const fn destination(&self) -> EntityId {
        self.destination
    }

    /// 线性增益（构造期由 `gain_db` 换算）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// ⭐ 这条目标对应的**路由边身份**（任务单 `#261`）。
    #[must_use]
    pub const fn edge(&self) -> Option<EntityId> {
        self.edge
    }

    /// 若为逐件 `SendToAux` 边，指向源轨中对应 GM 键的逐件组。
    #[must_use]
    pub const fn source_lane(&self) -> Option<u8> {
        self.source_lane
    }
}

/// ⭐ 一条边是否会被 [`RoutingPlan::compile`] 编译成**能搬运音频的出边**。
#[must_use]
pub fn edge_carries_audio(
    edge: &yeban_model::RoutingEdge,
    master: EntityId,
    is_track: impl Fn(EntityId) -> bool,
) -> bool {
    edge.kind != RoutingKind::Sidechain
        && edge.source_node != master
        && is_track(edge.source_node)
        && is_track(edge.destination_node)
}

/// `RoutingGraph` 的**实时可消费**投影。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingPlan {
    /// 可渲染节点（不含 master），按 PDC 拓扑序；前 `len` 项有效，上限
    slots: Vec<EntityId>,
    /// 节点到 `slots` 下标的 O(log T) 索引（避免实时回调线性扫描 `slots`）。
    slot_index: BTreeMap<EntityId, usize>,
    /// 与 `slots` 同长：该槽是否收到任意其它节点的音频出边（编译期预计算，避免每块 O(T² log T)）。
    has_incoming: Vec<bool>,
    /// 与 `slots` 同长的扁平出边表（RT 按槽 O(1) 索引，零 `BTreeMap` 查找）。
    routes_by_slot: Vec<Vec<RouteTarget>>,
    /// 每个节点的出边（含"没有出边 ⇒ 直连 master"的默认项）。
    routes: BTreeMap<EntityId, Vec<RouteTarget>>,
    /// 是否存在**非 master** 的目的地 ⇒ 实时侧是否需要总线暂存池。
    uses_buses: bool,
    /// 与 `slots` 同长的侧链目的槽位表（RT 按槽 O(1) 索引）。
    key_route_by_slot: Vec<Option<usize>>,
    /// 与 `slots` 同长的侧链源抽头槽位表（RT 按槽 O(1) 索引）。
    key_tap_by_slot: Vec<Option<usize>>,
    /// master 总线的侧链源抽头槽位（RT O(1) 读取）。
    master_key_route: Option<usize>,
    /// 侧链键路由（v1 单键）：目的节点 -> 源节点在抽头池里的槽位。
    key_routes: BTreeMap<EntityId, usize>,
    /// 键抽头源：源节点 -> 它在抽头池里的槽位（与 `key_routes` 的值同一把尺子）。
    key_sources: BTreeMap<EntityId, usize>,
    /// ⭐ 逐件侧链（期 5）：**同轨内**组 → 组的键路由（节点 -> 已求值路由表，
    lane_key_routes: BTreeMap<EntityId, Vec<LaneKeyRoute>>,
    /// ⭐ 逐件侧链（期 5）：lane 键抽头源 `(节点, 源组下标)` -> 抽头池槽位
    lane_key_sources: BTreeMap<(EntityId, usize), usize>,
    /// ⭐ 带 lane 端点（`source_lane` / `dest_lane` 任一非空）的 Sidechain 边总数
    lane_edges_declared: usize,
    /// ⭐ 其中被 [`Self::compile_lane_routes`] 真求值的条数；
    lane_edges_evaluated: usize,
    /// 按依赖深度（音频总线路由 + 侧链键依赖）分组的并行子图波次（每波内节点互不依赖，可跨核并行）。
    parallel_waves: Vec<Vec<usize>>,
}

/// ⭐ 一条已求值的**逐件**键路由（期 5）：同一条轨内，`source_group` 组的
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneKeyRoute {
    /// 源组在该轨 lane 组表里的下标。
    source_group: usize,
    /// 目的组在该轨 lane 组表里的下标。
    dest_group: usize,
    /// 键增益（线性；构造期由 `gain_db` 换算，缺省 1.0）。
    key_gain: f32,
    /// 来源边的身份（诊断与判据对账用）。
    edge: EntityId,
}

impl LaneKeyRoute {
    /// 源组下标。
    #[must_use]
    pub const fn source_group(&self) -> usize {
        self.source_group
    }

    /// 目的组下标。
    #[must_use]
    pub const fn dest_group(&self) -> usize {
        self.dest_group
    }

    /// 键增益（线性）。
    #[must_use]
    pub const fn key_gain(&self) -> f32 {
        self.key_gain
    }

    /// 来源边身份。
    #[must_use]
    pub const fn edge(&self) -> EntityId {
        self.edge
    }
}

/// ⭐ 一轨的 lane 布局投影（期 5 键求值的构造期输入）：每组的键集 + 目的组
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaneKeyLayout {
    /// 逐组的键集（组序 = `lane_chains` 原序）。
    pub groups: Vec<Vec<u8>>,
    /// 与 `groups` 同序：该组作目的时是否静态武装（链会执行压缩）。
    pub armed_groups: Vec<bool>,
}

impl RoutingPlan {
    /// 编译一份计划。
    #[must_use]
    pub fn compile(
        graph: &RoutingGraph,
        master: EntityId,
        tracks: &BTreeMap<EntityId, TrackParams>,
        order: &[EntityId],
    ) -> Self {
        let mut slots: Vec<EntityId> = Vec::with_capacity(tracks.len().min(MAX_TRACK_SLOTS));
        for node in order {
            if *node == master || !tracks.contains_key(node) {
                continue;
            }
            if slots.len() >= MAX_TRACK_SLOTS {
                break;
            }
            slots.push(*node);
        }
        for node in tracks.keys() {
            if slots.len() >= MAX_TRACK_SLOTS {
                break;
            }
            if *node == master || slots.contains(node) {
                continue;
            }
            slots.push(*node);
        }

        let mut outgoing: BTreeMap<EntityId, Vec<RouteTarget>> = BTreeMap::new();
        for edge in graph.edges.values() {
            if !edge_carries_audio(edge, master, |node| tracks.contains_key(&node)) {
                continue;
            }
            let gain = edge.gain_db.map_or(1.0, db_to_gain);
            outgoing
                .entry(edge.source_node)
                .or_default()
                .push(RouteTarget {
                    destination: edge.destination_node,
                    gain,
                    edge: Some(edge.id),
                    source_lane: edge.source_lane,
                });
        }

        let mut routes: BTreeMap<EntityId, Vec<RouteTarget>> = BTreeMap::new();
        let mut routes_by_slot: Vec<Vec<RouteTarget>> = Vec::with_capacity(slots.len());
        let mut uses_buses = false;
        for node in &slots {
            let targets = outgoing.remove(node).unwrap_or_default();
            let targets = if targets.is_empty() {
                vec![RouteTarget {
                    destination: master,
                    gain: 1.0,
                    edge: None,
                    source_lane: None,
                }]
            } else {
                targets
            };
            if targets.iter().any(|target| target.destination != master) {
                uses_buses = true;
            }
            routes_by_slot.push(targets.clone());
            routes.insert(*node, targets);
        }

        let slot_index: BTreeMap<EntityId, usize> = slots
            .iter()
            .enumerate()
            .map(|(index, node)| (*node, index))
            .collect();
        let mut has_incoming = vec![false; slots.len()];
        for source in &slots {
            if let Some(targets) = routes.get(source) {
                for route in targets {
                    if let Some(&dest_slot) = slot_index.get(&route.destination()) {
                        has_incoming[dest_slot] = true;
                    }
                }
            }
        }
        let mut key_routes: BTreeMap<EntityId, usize> = BTreeMap::new();
        let mut key_sources: BTreeMap<EntityId, usize> = BTreeMap::new();
        let mut lane_edges_declared = 0usize;
        for edge in graph.edges.values() {
            if edge.kind != RoutingKind::Sidechain {
                continue;
            }
            if edge.source_lane.is_some() || edge.dest_lane.is_some() {
                lane_edges_declared += 1;
                continue;
            }
            let source = edge.source_node;
            let dest = edge.destination_node;
            if source == master {
                continue;
            }
            if dest != master && !tracks.contains_key(&dest) {
                continue;
            }
            let Some(&source_slot) = slot_index.get(&source) else {
                continue;
            };
            if has_incoming[source_slot]
                && tracks.get(&source).map_or(0, TrackParams::device_count) > 0
            {
                continue;
            }
            if dest != master && !(source < dest) {
                continue;
            }
            if key_routes.contains_key(&dest) {
                continue;
            }
            key_routes.insert(dest, source_slot);
            key_sources.insert(source, source_slot);
        }

        let mut key_route_by_slot = vec![None; slots.len()];
        let mut key_tap_by_slot = vec![None; slots.len()];
        for (idx, node) in slots.iter().enumerate() {
            key_route_by_slot[idx] = key_routes.get(node).copied();
            key_tap_by_slot[idx] = key_sources.get(node).copied();
        }
        let master_key_route = key_routes.get(&master).copied();

        // 计算多核并行子图拓扑波次：同时满足音频总线边与侧链键依赖（DAG 分层，同层节点互不依赖）。
        let parallel_waves = compute_parallel_waves(&slots, &routes, &key_routes, &slot_index);

        Self {
            slots,
            slot_index,
            has_incoming,
            routes_by_slot,
            routes,
            uses_buses,
            key_route_by_slot,
            key_tap_by_slot,
            master_key_route,
            key_routes,
            key_sources,
            lane_key_routes: BTreeMap::new(),
            lane_key_sources: BTreeMap::new(),
            lane_edges_declared,
            lane_edges_evaluated: 0,
            parallel_waves,
        }
    }

    /// ⭐ 逐件键路由求值（期 5）：在节点级编译之后、由快照构造期拿着 lane
    pub fn compile_lane_routes(
        &mut self,
        graph: &RoutingGraph,
        layouts: &BTreeMap<EntityId, LaneKeyLayout>,
    ) {
        let mut routes: BTreeMap<EntityId, Vec<LaneKeyRoute>> = BTreeMap::new();
        let mut sources: BTreeMap<(EntityId, usize), usize> = BTreeMap::new();
        let mut evaluated = 0usize;
        for edge in graph.edges.values() {
            if edge.kind != RoutingKind::Sidechain {
                continue;
            }
            let (Some(source_key), Some(dest_key)) = (edge.source_lane, edge.dest_lane) else {
                continue;
            };
            if edge.source_node != edge.destination_node {
                continue;
            }
            let track = edge.source_node;
            let Some(layout) = layouts.get(&track) else {
                continue;
            };
            let Some(source_group) = layout
                .groups
                .iter()
                .position(|keys| keys.contains(&source_key))
            else {
                continue;
            };
            let Some(dest_group) = layout
                .groups
                .iter()
                .position(|keys| keys.contains(&dest_key))
            else {
                continue;
            };
            if !layout
                .armed_groups
                .get(dest_group)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let dest_routes = routes.entry(track).or_default();
            if dest_routes
                .iter()
                .any(|route| route.dest_group == dest_group)
            {
                continue;
            }
            if !sources.contains_key(&(track, source_group)) {
                let slot = sources.len();
                sources.insert((track, source_group), slot);
            }
            dest_routes.push(LaneKeyRoute {
                source_group,
                dest_group,
                key_gain: edge.gain_db.map_or(1.0, db_to_gain),
                edge: edge.id,
            });
            evaluated += 1;
        }
        self.lane_key_routes = routes;
        self.lane_key_sources = sources;
        self.lane_edges_evaluated = evaluated;
    }

    /// 可渲染节点（不含 master），按 PDC 拓扑序。
    #[must_use]
    pub fn slots(&self) -> &[EntityId] {
        &self.slots
    }

    /// 某个节点的出边（含默认直连 master 的项）；不在计划里的节点返回空切片。
    #[must_use]
    pub fn routes(&self, node: &EntityId) -> &[RouteTarget] {
        self.routes.get(node).map_or(&[], Vec::as_slice)
    }

    /// 按槽位下标 O(1) 读取出边（实时热路径专用，零 `BTreeMap` 查找）。
    #[inline]
    #[must_use]
    pub fn routes_at(&self, slot: usize) -> &[RouteTarget] {
        self.routes_by_slot.get(slot).map_or(&[], Vec::as_slice)
    }

    /// 按槽位下标 O(1) 读取是否有入站音频（实时热路径专用）。
    #[inline]
    #[must_use]
    pub fn has_incoming_at(&self, slot: usize) -> bool {
        self.has_incoming.get(slot).copied().unwrap_or(false)
    }

    /// 按槽位下标 O(1) 读取目的节点侧链键槽位（实时热路径专用）。
    #[inline]
    #[must_use]
    pub fn key_route_at(&self, slot: usize) -> Option<usize> {
        self.key_route_by_slot.get(slot).copied().flatten()
    }

    /// 按槽位下标 O(1) 读取源节点侧链抽头槽位（实时热路径专用）。
    #[inline]
    #[must_use]
    pub fn key_tap_at(&self, slot: usize) -> Option<usize> {
        self.key_tap_by_slot.get(slot).copied().flatten()
    }

    /// O(1) 读取 master 总线侧链键槽位（实时热路径专用）。
    #[inline]
    #[must_use]
    pub const fn master_key_route(&self) -> Option<usize> {
        self.master_key_route
    }

    /// 目的地节点在总线暂存池里的下标（不在池里 ⇒ `None`）。
    #[must_use]
    pub fn slot_of(&self, node: &EntityId) -> Option<usize> {
        self.slot_index.get(node).copied()
    }

    /// 是否存在**非 master** 的目的地 ⇒ 实时侧要跑总线暂存/转发那一段。
    #[must_use]
    pub const fn uses_buses(&self) -> bool {
        self.uses_buses
    }

    /// `node` 是否会**收到**别的节点搬来的音频（即它是某条出边的目的地）。
    #[must_use]
    pub fn has_incoming_audio(&self, node: &EntityId) -> bool {
        self.slot_index
            .get(node)
            .copied()
            .and_then(|slot| self.has_incoming.get(slot).copied())
            .unwrap_or(false)
    }

    /// 目的节点的键源抽头槽位（侧链 v1）：`None` = 该目的没有已求值的键路由
    #[must_use]
    pub fn key_route(&self, dest: &EntityId) -> Option<usize> {
        self.key_routes.get(dest).copied()
    }

    /// 源节点是不是某条已求值键路由的源；是 ⇒ 返回它在抽头池里的槽位
    #[must_use]
    pub fn key_tap_slot(&self, source: &EntityId) -> Option<usize> {
        self.key_sources.get(source).copied()
    }

    /// ⭐ 某轨已求值的逐件键路由（期 5）；没有 ⇒ 空切片（该轨无 lane 键控）。
    #[must_use]
    pub fn lane_key_routes(&self, track: &EntityId) -> &[LaneKeyRoute] {
        self.lane_key_routes.get(track).map_or(&[], Vec::as_slice)
    }

    /// ⭐ 某轨某个目的组的逐件键路由（期 5）；没有 ⇒ 该组走节目检波。
    #[must_use]
    pub fn lane_key_route_for(&self, track: &EntityId, dest_group: usize) -> Option<&LaneKeyRoute> {
        self.lane_key_routes
            .get(track)?
            .iter()
            .find(|route| route.dest_group == dest_group)
    }

    /// ⭐ `(轨, 源组)` 是不是某条已求值逐件键路由的源；是 ⇒ 它在 lane 抽头池
    #[must_use]
    pub fn lane_key_tap_slot(&self, track: &EntityId, source_group: usize) -> Option<usize> {
        self.lane_key_sources.get(&(*track, source_group)).copied()
    }

    /// ⭐ lane 抽头池需要的槽位总数（构造期定尺寸用）。
    #[must_use]
    pub fn lane_key_tap_slots(&self) -> usize {
        self.lane_key_sources.len()
    }

    /// ⭐ 带 lane 端点的 Sidechain 边总数（声明数；响亮读数）。
    #[must_use]
    pub const fn lane_edges_declared(&self) -> usize {
        self.lane_edges_declared
    }

    /// ⭐ 其中被真求值的条数；`declared - evaluated` 即未求值数（⛔ 不静默）。
    #[must_use]
    pub const fn lane_edges_evaluated(&self) -> usize {
        self.lane_edges_evaluated
    }

    /// 计划里的节点数（判据/诊断用）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// 是否没有任何可渲染节点。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// 按拓扑深度分组的多核并行子图波次；每个波次内为 `self.slots` 的升序下标，彼此无数据依赖。
    #[must_use]
    pub fn parallel_waves(&self) -> &[Vec<usize>] {
        &self.parallel_waves
    }

    /// 所有并行波次中的最大并行宽度（用于评估多核加速潜力与诊断）。
    #[must_use]
    pub fn max_wave_width(&self) -> usize {
        self.parallel_waves.iter().map(Vec::len).max().unwrap_or(0)
    }
}

/// 将已按拓扑序排列的 `slots` 按依赖深度划分为可并行波次（音频出边 + 侧链键依赖）。
fn compute_parallel_waves(
    slots: &[EntityId],
    routes: &BTreeMap<EntityId, Vec<RouteTarget>>,
    key_routes: &BTreeMap<EntityId, usize>,
    slot_index: &BTreeMap<EntityId, usize>,
) -> Vec<Vec<usize>> {
    let n = slots.len();
    if n == 0 {
        return Vec::new();
    }
    let mut depth = vec![0usize; n];
    // Kahn's topological relaxation: O(V + E) instead of O(V * E) Bellman-Ford loop.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for (u_idx, node) in slots.iter().enumerate() {
        if let Some(targets) = routes.get(node) {
            for target in targets {
                if let Some(&v_idx) = slot_index.get(&target.destination)
                    && v_idx != u_idx
                {
                    adj[u_idx].push(v_idx);
                    indeg[v_idx] += 1;
                }
            }
        }
    }
    for (dest_node, &src_slot) in key_routes {
        if let Some(&dst_slot) = slot_index.get(dest_node)
            && src_slot != dst_slot
        {
            adj[src_slot].push(dst_slot);
            indeg[dst_slot] += 1;
        }
    }
    let mut queue: Vec<usize> = indeg
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| (d == 0).then_some(i))
        .collect();
    let mut head = 0usize;
    while head < queue.len() {
        let u = queue[head];
        head += 1;
        let next_d = depth[u] + 1;
        for &v in &adj[u] {
            if depth[v] < next_d {
                depth[v] = next_d;
            }
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.push(v);
            }
        }
    }
    // Fallback if cycle somehow slipped past validation (preserves prior convergence guarantee).
    if queue.len() < n {
        for _ in 0..n {
            let mut changed = false;
            for (u, neighbors) in adj.iter().enumerate() {
                let next_d = depth[u] + 1;
                for &v in neighbors {
                    if depth[v] < next_d {
                        depth[v] = next_d;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    let max_depth = depth.iter().copied().max().unwrap_or(0);
    let mut waves: Vec<Vec<usize>> = vec![Vec::new(); max_depth + 1];
    for (idx, d) in depth.into_iter().enumerate() {
        waves[d].push(idx);
    }
    waves.retain(|w| !w.is_empty());
    waves
}

/// Solo-In-Place (SIP) 路由可闻性求值的统一核心（实/离线与快照共用）。
///
/// 规则：
/// 1. 显式 `mute` 始终静音该节点并阻断信号继续向下游/上游传播；
/// 2. 全工程无任何非主轨 `solo` 时，所有未静音节点均可闻；
/// 3. 存在 `solo` 时：
///    - 直接可闻：`!mute && (solo || solo_safe)`；
///    - 上游穿透（Bus 独奏）：若某未静音节点显式 `solo`（不含仅 `solo_safe` 的节点），
///      则沿音频出边指向它的未静音上游节点及其传递上游也变为可闻；
///    - 下游穿透（轨独奏 → 总线）：若某可闻节点沿音频出边送往未静音总线，
///      则该总线及其传递下游未静音总线也变为可闻（避免子轨独奏时被中间总线 `gate=0` 截断）。
fn resolve_solo_audibility_impl<I, E>(nodes: I, audio_edges: E) -> BTreeMap<EntityId, bool>
where
    I: IntoIterator<Item = (EntityId, bool, bool, bool)>,
    E: IntoIterator<Item = (EntityId, EntityId)>,
{
    let mut flags: BTreeMap<EntityId, (bool, bool, bool)> = BTreeMap::new();
    let mut any_solo = false;
    for (id, mute, solo, solo_safe) in nodes {
        if solo {
            any_solo = true;
        }
        flags.insert(id, (mute, solo, solo_safe));
    }

    let mut audible: BTreeMap<EntityId, bool> = BTreeMap::new();
    if !any_solo {
        for (&id, &(mute, _, _)) in &flags {
            audible.insert(id, !mute);
        }
        return audible;
    }

    let mut upstream_feed: BTreeMap<EntityId, bool> = BTreeMap::new();
    for (&id, &(mute, solo, solo_safe)) in &flags {
        let direct = !mute && (solo || solo_safe);
        audible.insert(id, direct);
        upstream_feed.insert(id, !mute && solo);
    }

    let edges: Vec<(EntityId, EntityId)> = audio_edges
        .into_iter()
        .filter(|(src, dst)| src != dst && flags.contains_key(src) && flags.contains_key(dst))
        .collect();

    if edges.is_empty() {
        return audible;
    }

    // Dense-indexed BFS: O(V + E) upstream + O(V + E) downstream (was O(V * E) Bellman-Ford).
    let ids: Vec<EntityId> = flags.keys().copied().collect();
    let n = ids.len();
    let muted: Vec<bool> = ids.iter().map(|id| flags[id].0).collect();
    let mut rev_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut fwd_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (src, dst) in edges {
        if let (Ok(u), Ok(v)) = (ids.binary_search(&src), ids.binary_search(&dst)) {
            rev_adj[v].push(u);
            fwd_adj[u].push(v);
        }
    }
    let mut up_vis: Vec<bool> = ids.iter().map(|id| upstream_feed[id]).collect();
    let mut aud_vis: Vec<bool> = ids.iter().map(|id| audible[id]).collect();
    let mut queue: Vec<usize> = (0..n).filter(|&i| up_vis[i]).collect();
    let mut head = 0usize;
    while head < queue.len() {
        let dst = queue[head];
        head += 1;
        for &src in &rev_adj[dst] {
            if !muted[src] && !up_vis[src] {
                up_vis[src] = true;
                aud_vis[src] = true;
                queue.push(src);
            }
        }
    }
    queue.clear();
    queue.extend((0..n).filter(|&i| aud_vis[i]));
    head = 0;
    while head < queue.len() {
        let src = queue[head];
        head += 1;
        for &dst in &fwd_adj[src] {
            if !muted[dst] && !aud_vis[dst] {
                aud_vis[dst] = true;
                queue.push(dst);
            }
        }
    }
    for (i, id) in ids.iter().enumerate() {
        audible.insert(*id, aud_vis[i]);
    }

    audible
}

/// 基于编译期 [`RoutingPlan`] 求解全工程非主轨的 SIP 有效可闻表。
#[must_use]
pub fn resolve_solo_audibility(
    tracks: &BTreeMap<EntityId, TrackParams>,
    master: EntityId,
    routing: &RoutingPlan,
) -> BTreeMap<EntityId, bool> {
    let nodes = tracks
        .iter()
        .filter(|(id, _)| **id != master)
        .map(|(id, p)| (*id, p.is_muted(), p.is_soloed(), p.is_solo_safe()));
    let mut edges: Vec<(EntityId, EntityId)> = Vec::new();
    for (slot_idx, &src) in routing.slots().iter().enumerate() {
        for route in routing.routes_at(slot_idx) {
            let dst = route.destination();
            if dst != master {
                edges.push((src, dst));
            }
        }
    }
    resolve_solo_audibility_impl(nodes, edges)
}

/// 基于模型工程 [`yeban_model::YebanProjectV1`] 求解全工程非主轨的 SIP 有效可闻表
///（供音符调度、音频片段投影、离线渲染与 UI 可闻性提示共享同一口径）。
#[must_use]
pub fn resolve_project_solo_audibility(
    project: &yeban_model::YebanProjectV1,
) -> BTreeMap<EntityId, bool> {
    let master = project.master_bus_track_id;
    let nodes = project
        .tracks
        .iter()
        .filter(|(id, _)| **id != master)
        .map(|(id, t)| {
            (
                *id,
                project.track_effective_mute(*id),
                project.track_effective_solo(*id),
                t.solo_safe,
            )
        });
    let edges = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| {
            edge_carries_audio(edge, master, |id| project.tracks.contains_key(&id))
                && edge.destination_node != master
        })
        .map(|edge| (edge.source_node, edge.destination_node));
    resolve_solo_audibility_impl(nodes, edges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{RoutingEdge, TrackV3};

    #[test]
    fn parallel_waves_group_independent_tracks_and_order_buses() {
        let master = EntityId::new();
        let t1 = EntityId::new();
        let t2 = EntityId::new();
        let t3 = EntityId::new();
        let bus = EntityId::new();

        let mut graph = RoutingGraph {
            nodes: vec![t1, t2, t3, bus, master],
            ..Default::default()
        };
        let e1 = EntityId::new();
        let e2 = EntityId::new();
        let e3 = EntityId::new();
        graph.edges.insert(
            e1,
            RoutingEdge {
                id: e1,
                source_node: t1,
                destination_node: bus,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        graph.edges.insert(
            e2,
            RoutingEdge {
                id: e2,
                source_node: t2,
                destination_node: bus,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        graph.edges.insert(
            e3,
            RoutingEdge {
                id: e3,
                source_node: bus,
                destination_node: master,
                kind: RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );

        let mut tracks = BTreeMap::new();
        for id in [t1, t2, t3, bus] {
            let tr = TrackV3 {
                id,
                ..Default::default()
            };
            tracks.insert(id, TrackParams::from_track(&tr, 0));
        }
        let plan = RoutingPlan::compile(&graph, master, &tracks, &[t1, t2, t3, bus, master]);
        assert_eq!(plan.parallel_waves().len(), 2);
        assert_eq!(plan.parallel_waves()[0], vec![0, 1, 2]);
        assert_eq!(plan.parallel_waves()[1], vec![3]);
        assert_eq!(plan.max_wave_width(), 3);
    }

    /// ⭐ 手册 ch07「实时与导出对没有输出的处理不同」判据（T-FIX-2019731 U1）：
    /// 没有音频出边的节点在实时计划里补一条直连 master 的默认路由（增益 1.0、
    /// 无边身份）；只有发送边的轨已有音频出边，不触发默认路由；只有侧链边的
    /// 轨同样触发（侧链不搬运音频）。
    #[test]
    fn implicit_master_route_only_without_audio_outgoing_edge() {
        let master = EntityId::new();
        let unrouted = EntityId::new();
        let send_only = EntityId::new();
        let sidechain_only = EntityId::new();
        let aux = EntityId::new();

        let mut graph = RoutingGraph {
            nodes: vec![unrouted, send_only, sidechain_only, aux, master],
            ..Default::default()
        };
        let send_edge = EntityId::new();
        graph.edges.insert(
            send_edge,
            RoutingEdge {
                id: send_edge,
                source_node: send_only,
                destination_node: aux,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let key_edge = EntityId::new();
        graph.edges.insert(
            key_edge,
            RoutingEdge {
                id: key_edge,
                source_node: sidechain_only,
                destination_node: aux,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );

        let mut tracks = BTreeMap::new();
        for id in [unrouted, send_only, sidechain_only, aux] {
            let tr = TrackV3 {
                id,
                ..Default::default()
            };
            tracks.insert(id, TrackParams::from_track(&tr, 0));
        }
        let plan = RoutingPlan::compile(
            &graph,
            master,
            &tracks,
            &[unrouted, send_only, sidechain_only, aux, master],
        );

        let implicit = plan.routes(&unrouted);
        assert_eq!(implicit.len(), 1, "无出边 ⇒ 一条默认直连 master");
        assert_eq!(implicit[0].destination(), master);
        assert_eq!(implicit[0].gain(), 1.0);
        assert_eq!(implicit[0].edge(), None, "默认路由没有边身份");

        let send_routes = plan.routes(&send_only);
        assert_eq!(send_routes.len(), 1, "只有发送边 ⇒ 不补默认路由");
        assert_eq!(send_routes[0].destination(), aux);
        assert_eq!(send_routes[0].edge(), Some(send_edge));

        let key_routes = plan.routes(&sidechain_only);
        assert_eq!(key_routes.len(), 1, "只有侧链边 ⇒ 仍补默认直连 master");
        assert_eq!(key_routes[0].destination(), master);
        assert_eq!(key_routes[0].edge(), None);
    }

    fn make_track_param(id: EntityId, mute: bool, solo: bool, solo_safe: bool) -> TrackParams {
        let tr = TrackV3 {
            id,
            mute,
            solo,
            solo_safe,
            ..Default::default()
        };
        TrackParams::from_track(&tr, 0)
    }

    #[test]
    fn solo_on_track_passes_through_downstream_buses_and_blocks_siblings() {
        let master = EntityId::new();
        let vocal = EntityId::new();
        let kick = EntityId::new();
        let snare = EntityId::new();
        let drum_bus = EntityId::new();
        let mix_bus = EntityId::new();

        let mut tracks = BTreeMap::new();
        tracks.insert(master, make_track_param(master, false, false, false));
        tracks.insert(vocal, make_track_param(vocal, false, false, false));
        tracks.insert(kick, make_track_param(kick, false, true, false));
        tracks.insert(snare, make_track_param(snare, false, false, false));
        tracks.insert(drum_bus, make_track_param(drum_bus, false, false, false));
        tracks.insert(mix_bus, make_track_param(mix_bus, false, false, false));

        let mut graph = RoutingGraph::default();
        for (src, dst, kind) in [
            (kick, drum_bus, RoutingKind::TrackToBus),
            (snare, drum_bus, RoutingKind::TrackToBus),
            (drum_bus, mix_bus, RoutingKind::TrackToBus),
            (mix_bus, master, RoutingKind::BusToMaster),
        ] {
            let e = RoutingEdge {
                id: EntityId::new(),
                source_node: src,
                destination_node: dst,
                kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            };
            graph.edges.insert(e.id, e);
        }
        let order = vec![vocal, kick, snare, drum_bus, mix_bus];
        let plan = RoutingPlan::compile(&graph, master, &tracks, &order);
        let audible = resolve_solo_audibility(&tracks, master, &plan);

        assert_eq!(audible.get(&kick), Some(&true));
        assert_eq!(
            audible.get(&drum_bus),
            Some(&true),
            "downstream bus must pass soloed track"
        );
        assert_eq!(
            audible.get(&mix_bus),
            Some(&true),
            "nested downstream bus must pass soloed track"
        );
        assert_eq!(
            audible.get(&snare),
            Some(&false),
            "un-soloed sibling must stay silent"
        );
        assert_eq!(
            audible.get(&vocal),
            Some(&false),
            "un-soloed direct track must stay silent"
        );
    }

    #[test]
    fn muted_downstream_bus_still_silences_soloed_track() {
        let master = EntityId::new();
        let kick = EntityId::new();
        let drum_bus = EntityId::new();
        let mix_bus = EntityId::new();

        let mut tracks = BTreeMap::new();
        tracks.insert(master, make_track_param(master, false, false, false));
        tracks.insert(kick, make_track_param(kick, false, true, false));
        tracks.insert(drum_bus, make_track_param(drum_bus, true, false, false));
        tracks.insert(mix_bus, make_track_param(mix_bus, false, false, false));

        let mut graph = RoutingGraph::default();
        for (src, dst, kind) in [
            (kick, drum_bus, RoutingKind::TrackToBus),
            (drum_bus, mix_bus, RoutingKind::TrackToBus),
            (mix_bus, master, RoutingKind::BusToMaster),
        ] {
            let e = RoutingEdge {
                id: EntityId::new(),
                source_node: src,
                destination_node: dst,
                kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            };
            graph.edges.insert(e.id, e);
        }
        let plan = RoutingPlan::compile(&graph, master, &tracks, &[kick, drum_bus, mix_bus]);
        let audible = resolve_solo_audibility(&tracks, master, &plan);

        assert_eq!(audible.get(&kick), Some(&true));
        assert_eq!(
            audible.get(&drum_bus),
            Some(&false),
            "explicit mute on bus must win"
        );
        assert_eq!(
            audible.get(&mix_bus),
            Some(&false),
            "muted bus must stop downstream propagation"
        );
    }

    #[test]
    fn solo_on_bus_enables_non_muted_upstream_tracks_but_solo_safe_aux_does_not() {
        let master = EntityId::new();
        let kick = EntityId::new();
        let snare = EntityId::new();
        let piano = EntityId::new();
        let drum_bus = EntityId::new();
        let reverb_aux = EntityId::new();

        let mut tracks = BTreeMap::new();
        tracks.insert(master, make_track_param(master, false, false, false));
        tracks.insert(kick, make_track_param(kick, false, false, false));
        tracks.insert(snare, make_track_param(snare, true, false, false));
        tracks.insert(piano, make_track_param(piano, false, false, false));
        tracks.insert(drum_bus, make_track_param(drum_bus, false, true, false));
        tracks.insert(reverb_aux, make_track_param(reverb_aux, false, false, true));

        let mut graph = RoutingGraph::default();
        for (src, dst) in [(kick, drum_bus), (snare, drum_bus), (piano, reverb_aux)] {
            let e = RoutingEdge {
                id: EntityId::new(),
                source_node: src,
                destination_node: dst,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            };
            graph.edges.insert(e.id, e);
        }
        let plan = RoutingPlan::compile(
            &graph,
            master,
            &tracks,
            &[kick, snare, piano, drum_bus, reverb_aux],
        );
        let audible = resolve_solo_audibility(&tracks, master, &plan);

        assert_eq!(audible.get(&drum_bus), Some(&true));
        assert_eq!(
            audible.get(&kick),
            Some(&true),
            "upstream child of soloed bus must sound"
        );
        assert_eq!(
            audible.get(&snare),
            Some(&false),
            "muted upstream child stays silent"
        );
        assert_eq!(
            audible.get(&reverb_aux),
            Some(&true),
            "solo_safe aux stays open"
        );
        assert_eq!(
            audible.get(&piano),
            Some(&false),
            "solo_safe aux must NOT unmute un-soloed senders"
        );
    }

    /// 幻影目的边不得吞掉无出边轨默认直连 master（T-FIX-2020130 / F2）。
    #[test]
    fn phantom_destination_edge_does_not_swallow_default_direct_master() {
        let master = EntityId::new();
        let track = EntityId::new();
        let phantom = EntityId::new();
        let edge_id = EntityId::new();
        let mut graph = RoutingGraph {
            nodes: vec![track, phantom, master],
            ..Default::default()
        };
        graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track,
                destination_node: phantom,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            track,
            TrackParams::from_track(
                &TrackV3 {
                    id: track,
                    ..Default::default()
                },
                0,
            ),
        );
        let plan = RoutingPlan::compile(&graph, master, &tracks, &[track, master]);
        let routes = plan.routes.get(&track).expect("源轨必须有路由表项");
        assert!(
            routes
                .iter()
                .any(|r| r.destination == master && r.edge.is_none()),
            "幻影目的边不得压制默认直连 master：{routes:?}"
        );
        assert!(
            !routes.iter().any(|r| r.destination == phantom),
            "幻影端点不得成为音频输出目标：{routes:?}"
        );
    }
}
