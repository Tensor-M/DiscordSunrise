use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use sunrise_abi::css::{
    Combinator, CompiledRule, CompiledSelector, CompiledStylesheet, EffectPatch, SelectorCompound,
    SelectorPredicate, SymbolId, SymbolInterner, TaffyPatch, VisualStylePatch,
};

use crate::compiler::{
    ID_CONTAINS_ATTR_KEY, merge_effect_patch, merge_taffy_patch, merge_visual_patch,
};

pub mod state_flags {
    pub const NONE: u8 = 0;
    pub const HOVER: u8 = 1 << 0;
    pub const ACTIVE: u8 = 1 << 1;
    pub const FOCUS: u8 = 1 << 2;
    pub const CHECKED: u8 = 1 << 3;
    pub const DISABLED: u8 = 1 << 4;
}

#[derive(Debug, Clone, Copy)]
pub struct MatchNode<'a> {
    pub id_sym: Option<SymbolId>,
    pub id_str: &'a str,
    pub classes: &'a [SymbolId],
    pub role: Option<SymbolId>,
    pub label: Option<SymbolId>,
    pub view_tag: Option<SymbolId>,
    pub leyline_tag: Option<SymbolId>,
    pub data_attrs: &'a [(SymbolId, SymbolId)],
    pub state_flags: u8,
    pub sibling_index: u32,
    pub sibling_count: u32,
    pub children: &'a [u32],
}

impl<'a> Default for MatchNode<'a> {
    fn default() -> Self {
        Self {
            id_sym: None,
            id_str: "",
            classes: &[],
            role: None,
            label: None,
            view_tag: None,
            leyline_tag: None,
            data_attrs: &[],
            state_flags: state_flags::NONE,
            sibling_index: 1,
            sibling_count: 1,
            children: &[],
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Range {
    start: u32,
    len: u32,
}

impl Range {
    #[inline(always)]
    fn slice<'a, T>(self, pool: &'a [T]) -> &'a [T] {
        let s = self.start as usize;
        &pool[s..s + self.len as usize]
    }
}

#[derive(Debug, Clone, Copy)]
enum FlatPred {
    Any,
    IdExact(SymbolId),
    IdPrefix(u32, u16),
    IdSuffix(u32, u16),
    IdContains(u32, u16),
    Class(SymbolId),
    Role(SymbolId),
    Label(SymbolId),
    ViewTag(SymbolId),
    LeylineTag(SymbolId),
    DataAttr { key: SymbolId, value: Option<SymbolId> },
    StateMask(u8),
    FirstChild,
    LastChild,
    NthChild { a: i32, b: i32 },
    Not(u32),
    Has(u32),
}

#[derive(Debug, Clone, Copy)]
struct FlatStep {
    combinator: Combinator,
    compound_start: u32,
    compound_len: u16,
}

#[derive(Debug, Clone, Copy)]
struct FlatSelector {
    head_start: u32,
    head_len: u16,
    steps_start: u32,
    steps_len: u16,
    anchor_child_only: bool,
}

#[derive(Debug, Clone, Copy)]
struct FlatRule {
    head_extra_start: u32,
    head_extra_len: u16,
    steps_start: u32,
    steps_len: u16,
    source_rule_idx: u32,
}

#[derive(Debug, Clone)]
struct ByteTrie {
    root_lut: [u32; 256],
    nodes: Vec<TrieNode>,
    edges: Vec<(u8, u32)>,
    rule_pool: Vec<u32>,
}

#[derive(Debug, Clone, Copy, Default)]
struct TrieNode {
    edge_start: u32,
    edge_len: u16,
    rules_start: u32,
    rules_len: u16,
}

impl ByteTrie {
    fn from_entries(entries: &mut [(Vec<u8>, u32)]) -> Self {
        let mut trie = Self {
            root_lut: [u32::MAX; 256],
            nodes: vec![TrieNode::default()],
            edges: Vec::new(),
            rule_pool: Vec::new(),
        };
        if entries.is_empty() {
            return trie;
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

        let mut build_map: Vec<Vec<(u8, u32)>> = vec![Vec::new()];
        let mut build_rules: Vec<Vec<u32>> = vec![Vec::new()];

        for (key, rule_idx) in entries.iter() {
            let mut cur = 0usize;
            for &b in key.iter() {
                if let Some(&(_, next)) = build_map[cur].iter().find(|&&(eb, _)| eb == b) {
                    cur = next as usize;
                } else {
                    let next = build_map.len() as u32;
                    build_map[cur].push((b, next));
                    build_map.push(Vec::new());
                    build_rules.push(Vec::new());
                    cur = next as usize;
                }
            }
            build_rules[cur].push(*rule_idx);
        }

        trie.nodes.resize(build_map.len(), TrieNode::default());
        for i in 0..build_map.len() {
            let edge_start = trie.edges.len() as u32;
            let edge_len = build_map[i].len() as u16;
            trie.edges.extend_from_slice(&build_map[i]);

            let rules_start = trie.rule_pool.len() as u32;
            let rules_len = build_rules[i].len() as u16;
            trie.rule_pool.extend_from_slice(&build_rules[i]);

            trie.nodes[i] = TrieNode {
                edge_start,
                edge_len,
                rules_start,
                rules_len,
            };
        }

        for &(b, next) in &build_map[0] {
            trie.root_lut[b as usize] = next;
        }
        trie
    }

    #[inline(always)]
    fn is_empty(&self) -> bool {
        self.rule_pool.is_empty()
    }

    #[inline(always)]
    fn visit_prefixes(&self, text: &[u8], mut f: impl FnMut(u32)) {
        let Some(&first) = text.first() else {
            return;
        };
        let mut node_idx = self.root_lut[first as usize];
        if node_idx == u32::MAX {
            return;
        }
        let mut pos = 1usize;
        loop {
            let node = self.nodes[node_idx as usize];
            if node.rules_len != 0 {
                let s = node.rules_start as usize;
                for &r in &self.rule_pool[s..s + node.rules_len as usize] {
                    f(r);
                }
            }
            if pos >= text.len() || node.edge_len == 0 {
                break;
            }
            let b = text[pos];
            let es = node.edge_start as usize;
            let mut next = u32::MAX;
            for &(eb, child) in &self.edges[es..es + node.edge_len as usize] {
                if eb == b {
                    next = child;
                    break;
                }
            }
            if next == u32::MAX {
                break;
            }
            node_idx = next;
            pos += 1;
        }
    }

    #[inline(always)]
    fn visit_suffixes(&self, text: &[u8], mut f: impl FnMut(u32)) {
        let Some(&last) = text.last() else {
            return;
        };
        let mut node_idx = self.root_lut[last as usize];
        if node_idx == u32::MAX {
            return;
        }
        let mut pos = text.len() - 1;
        loop {
            let node = self.nodes[node_idx as usize];
            if node.rules_len != 0 {
                let s = node.rules_start as usize;
                for &r in &self.rule_pool[s..s + node.rules_len as usize] {
                    f(r);
                }
            }
            if pos == 0 || node.edge_len == 0 {
                break;
            }
            pos -= 1;
            let b = text[pos];
            let es = node.edge_start as usize;
            let mut next = u32::MAX;
            for &(eb, child) in &self.edges[es..es + node.edge_len as usize] {
                if eb == b {
                    next = child;
                    break;
                }
            }
            if next == u32::MAX {
                break;
            }
            node_idx = next;
        }
    }
}

pub struct SelectorIndex {
    interner: SymbolInterner,
    sym_to_id: FxHashMap<String, SymbolId>,
    str_pool: Vec<u8>,
    pred_pool: Vec<FlatPred>,
    step_pool: Vec<FlatStep>,
    sel_pool: Vec<FlatSelector>,
    flat_rules: Vec<FlatRule>,
    sorted_rules: Vec<CompiledRule>,
    bucket_pool: Vec<u32>,
    by_id_exact: FxHashMap<SymbolId, Range>,
    by_id_prefix: ByteTrie,
    by_id_suffix: ByteTrie,
    by_view: FxHashMap<SymbolId, Range>,
    by_leyline: FxHashMap<SymbolId, Range>,
    by_role: FxHashMap<SymbolId, Range>,
    by_label: FxHashMap<SymbolId, Range>,
    by_class: FxHashMap<SymbolId, Range>,
    by_data_key: FxHashMap<SymbolId, Range>,
    by_id_contains: Range,
    wildcard: Range,
    id_contains_sym: Option<SymbolId>,
}

impl SelectorIndex {
    pub fn build(sheet: &CompiledStylesheet) -> Self {
        let mut sorted_rules = sheet.rules.clone();
        sorted_rules.sort_by_key(|r| (r.layer, r.selector.specificity, r.order_index));

        let interner = sheet.interner.clone();
        let mut sym_to_id = FxHashMap::with_capacity_and_hasher(interner.symbols.len(), Default::default());
        for (idx, s) in interner.symbols.iter().enumerate() {
            sym_to_id.insert(s.clone(), idx as SymbolId);
        }
        let id_contains_sym = sym_to_id.get(ID_CONTAINS_ATTR_KEY).copied();

        let mut str_pool = Vec::new();
        let mut pred_pool = Vec::new();
        let mut step_pool = Vec::new();
        let mut sel_pool = Vec::new();
        let mut flat_rules = Vec::with_capacity(sorted_rules.len());

        let mut id_exact_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut id_prefix_tmp: Vec<(Vec<u8>, u32)> = Vec::new();
        let mut id_suffix_tmp: Vec<(Vec<u8>, u32)> = Vec::new();
        let mut view_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut leyline_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut role_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut label_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut class_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut data_tmp: FxHashMap<SymbolId, Vec<u32>> = FxHashMap::default();
        let mut id_contains_tmp: Vec<u32> = Vec::new();
        let mut wildcard_tmp: Vec<u32> = Vec::new();

        for (rule_idx_usize, rule) in sorted_rules.iter().enumerate() {
            let rule_idx = rule_idx_usize as u32;
            let (bucket_idx, bucket_type) = select_best_head_predicate(&rule.selector.head, id_contains_sym);

            let mut head_extra = Vec::new();
            for (i, pred) in rule.selector.head.predicates.iter().enumerate() {
                if Some(i) == bucket_idx && bucket_type.guaranteed_by_bucket() {
                    continue;
                }
                if matches!(pred, SelectorPredicate::Any) {
                    continue;
                }
                let fp = lower_pred(
                    pred,
                    &interner,
                    id_contains_sym,
                    &mut str_pool,
                    &mut pred_pool,
                    &mut step_pool,
                    &mut sel_pool,
                );
                head_extra.push(fp);
            }
            let head_extra_start = pred_pool.len() as u32;
            let head_extra_len = head_extra.len() as u16;
            pred_pool.extend_from_slice(&head_extra);

            let (steps_start, steps_len) = lower_chain(
                &rule.selector.chain,
                &interner,
                id_contains_sym,
                &mut str_pool,
                &mut pred_pool,
                &mut step_pool,
                &mut sel_pool,
            );

            flat_rules.push(FlatRule {
                head_extra_start,
                head_extra_len,
                steps_start,
                steps_len,
                source_rule_idx: rule_idx,
            });

            match bucket_type {
                BucketType::IdExact(sym) => id_exact_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::IdPrefix(sym) => {
                    if let Some(s) = interner.resolve(sym) {
                        id_prefix_tmp.push((s.as_bytes().to_vec(), rule_idx));
                    } else {
                        wildcard_tmp.push(rule_idx);
                    }
                }
                BucketType::IdSuffix(sym) => {
                    if let Some(s) = interner.resolve(sym) {
                        let mut rev = s.as_bytes().to_vec();
                        rev.reverse();
                        id_suffix_tmp.push((rev, rule_idx));
                    } else {
                        wildcard_tmp.push(rule_idx);
                    }
                }
                BucketType::ViewTag(sym) => view_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::LeylineTag(sym) => leyline_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::Role(sym) => role_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::Label(sym) => label_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::Class(sym) => class_tmp.entry(sym).or_default().push(rule_idx),
                BucketType::DataAttr(key) => data_tmp.entry(key).or_default().push(rule_idx),
                BucketType::IdContains => id_contains_tmp.push(rule_idx),
                BucketType::Wildcard => wildcard_tmp.push(rule_idx),
            }
        }

        let mut bucket_pool = Vec::new();
        let pack_map = |tmp: FxHashMap<SymbolId, Vec<u32>>, pool: &mut Vec<u32>| {
            let mut map = FxHashMap::with_capacity_and_hasher(tmp.len(), Default::default());
            for (k, list) in tmp {
                let start = pool.len() as u32;
                let len = list.len() as u32;
                pool.extend_from_slice(&list);
                map.insert(k, Range { start, len });
            }
            map
        };

        let by_id_exact = pack_map(id_exact_tmp, &mut bucket_pool);
        let by_view = pack_map(view_tmp, &mut bucket_pool);
        let by_leyline = pack_map(leyline_tmp, &mut bucket_pool);
        let by_role = pack_map(role_tmp, &mut bucket_pool);
        let by_label = pack_map(label_tmp, &mut bucket_pool);
        let by_class = pack_map(class_tmp, &mut bucket_pool);
        let by_data_key = pack_map(data_tmp, &mut bucket_pool);

        let id_contains_start = bucket_pool.len() as u32;
        bucket_pool.extend_from_slice(&id_contains_tmp);
        let by_id_contains = Range {
            start: id_contains_start,
            len: id_contains_tmp.len() as u32,
        };

        let wildcard_start = bucket_pool.len() as u32;
        bucket_pool.extend_from_slice(&wildcard_tmp);
        let wildcard = Range {
            start: wildcard_start,
            len: wildcard_tmp.len() as u32,
        };

        let by_id_prefix = ByteTrie::from_entries(&mut id_prefix_tmp);
        let by_id_suffix = ByteTrie::from_entries(&mut id_suffix_tmp);

        Self {
            interner,
            sym_to_id,
            str_pool,
            pred_pool,
            step_pool,
            sel_pool,
            flat_rules,
            sorted_rules,
            bucket_pool,
            by_id_exact,
            by_id_prefix,
            by_id_suffix,
            by_view,
            by_leyline,
            by_role,
            by_label,
            by_class,
            by_data_key,
            by_id_contains,
            wildcard,
            id_contains_sym,
        }
    }

    #[inline(always)]
    pub fn lookup_symbol(&self, s: &str) -> Option<SymbolId> {
        self.sym_to_id.get(s).copied()
    }

    #[inline(always)]
    pub fn interner(&self) -> &SymbolInterner {
        &self.interner
    }

    #[inline(always)]
    pub fn rule_count(&self) -> usize {
        self.sorted_rules.len()
    }

    #[inline(always)]
    pub fn rule(&self, index: u32) -> &CompiledRule {
        &self.sorted_rules[index as usize]
    }

    #[inline(always)]
    pub fn id_contains_symbol(&self) -> Option<SymbolId> {
        self.id_contains_sym
    }

    #[inline]
    pub fn match_node_in_tree(
        &self,
        nodes: &[MatchNode<'_>],
        ancestors: &[u32],
        prev_sibling: Option<u32>,
        node_idx: u32,
        out: &mut SmallVec<[u32; 16]>,
    ) {
        out.clear();
        let node = &nodes[node_idx as usize];
        self.collect_candidates(node, nodes, ancestors, prev_sibling, out);
        if out.len() > 1 {
            insertion_sort_u32(out);
        }
    }

    #[inline(always)]
    pub fn match_stack(&self, stack: &[MatchNode<'_>], out: &mut SmallVec<[u32; 16]>) {
        out.clear();
        let Some((node, parent_stack)) = stack.split_last() else {
            return;
        };
        let mut try_rule = |rule_idx: u32| {
            let fr = &self.flat_rules[rule_idx as usize];
            if self.matches_rule_stack(fr, node, parent_stack) {
                out.push(fr.source_rule_idx);
            }
        };

        if let Some(id) = node.id_sym {
            if let Some(&range) = self.by_id_exact.get(&id) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if !node.id_str.is_empty() {
            let bytes = node.id_str.as_bytes();
            if !self.by_id_prefix.is_empty() {
                self.by_id_prefix.visit_prefixes(bytes, |r| try_rule(r));
            }
            if !self.by_id_suffix.is_empty() {
                self.by_id_suffix.visit_suffixes(bytes, |r| try_rule(r));
            }
            if self.by_id_contains.len != 0 {
                for &r in self.by_id_contains.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(v) = node.view_tag {
            if let Some(&range) = self.by_view.get(&v) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(l) = node.leyline_tag {
            if let Some(&range) = self.by_leyline.get(&l) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(role) = node.role {
            if let Some(&range) = self.by_role.get(&role) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(label) = node.label {
            if let Some(&range) = self.by_label.get(&label) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if !node.classes.is_empty() && !self.by_class.is_empty() {
            for &cls in node.classes {
                if let Some(&range) = self.by_class.get(&cls) {
                    for &r in range.slice(&self.bucket_pool) {
                        try_rule(r);
                    }
                }
            }
        }
        if !node.data_attrs.is_empty() && !self.by_data_key.is_empty() {
            for &(k, _) in node.data_attrs {
                if let Some(&range) = self.by_data_key.get(&k) {
                    for &r in range.slice(&self.bucket_pool) {
                        try_rule(r);
                    }
                }
            }
        }
        if self.wildcard.len != 0 {
            for &r in self.wildcard.slice(&self.bucket_pool) {
                try_rule(r);
            }
        }

        if out.len() > 1 {
            insertion_sort_u32(out);
        }
    }

    #[inline(always)]
    fn collect_candidates(
        &self,
        node: &MatchNode<'_>,
        nodes: &[MatchNode<'_>],
        ancestors: &[u32],
        prev_sibling: Option<u32>,
        out: &mut SmallVec<[u32; 16]>,
    ) {
        let mut try_rule = |rule_idx: u32| {
            let fr = &self.flat_rules[rule_idx as usize];
            if self.matches_rule_tree(fr, node, nodes, ancestors, prev_sibling) {
                out.push(fr.source_rule_idx);
            }
        };

        if let Some(id) = node.id_sym {
            if let Some(&range) = self.by_id_exact.get(&id) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if !node.id_str.is_empty() {
            let bytes = node.id_str.as_bytes();
            if !self.by_id_prefix.is_empty() {
                self.by_id_prefix.visit_prefixes(bytes, |r| try_rule(r));
            }
            if !self.by_id_suffix.is_empty() {
                self.by_id_suffix.visit_suffixes(bytes, |r| try_rule(r));
            }
            if self.by_id_contains.len != 0 {
                for &r in self.by_id_contains.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(v) = node.view_tag {
            if let Some(&range) = self.by_view.get(&v) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(l) = node.leyline_tag {
            if let Some(&range) = self.by_leyline.get(&l) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(role) = node.role {
            if let Some(&range) = self.by_role.get(&role) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if let Some(label) = node.label {
            if let Some(&range) = self.by_label.get(&label) {
                for &r in range.slice(&self.bucket_pool) {
                    try_rule(r);
                }
            }
        }
        if !node.classes.is_empty() && !self.by_class.is_empty() {
            for &cls in node.classes {
                if let Some(&range) = self.by_class.get(&cls) {
                    for &r in range.slice(&self.bucket_pool) {
                        try_rule(r);
                    }
                }
            }
        }
        if !node.data_attrs.is_empty() && !self.by_data_key.is_empty() {
            for &(k, _) in node.data_attrs {
                if let Some(&range) = self.by_data_key.get(&k) {
                    for &r in range.slice(&self.bucket_pool) {
                        try_rule(r);
                    }
                }
            }
        }
        if self.wildcard.len != 0 {
            for &r in self.wildcard.slice(&self.bucket_pool) {
                try_rule(r);
            }
        }
    }

    pub fn resolve_cascade(&self, matched_rule_indices: &[u32]) -> (TaffyPatch, VisualStylePatch, EffectPatch) {
        let mut taffy = TaffyPatch::default();
        let mut visual = VisualStylePatch::default();
        let mut effect = EffectPatch::default();
        for &idx in matched_rule_indices {
            let rule = &self.sorted_rules[idx as usize];
            merge_taffy_patch(&mut taffy, &rule.taffy);
            merge_visual_patch(&mut visual, &rule.visual);
            merge_effect_patch(&mut effect, &rule.effect);
        }
        (taffy, visual, effect)
    }

    #[inline(always)]
    fn matches_rule_stack(&self, fr: &FlatRule, node: &MatchNode<'_>, parents: &[MatchNode<'_>]) -> bool {
        if fr.head_extra_len != 0 {
            let s = fr.head_extra_start as usize;
            for &pred in &self.pred_pool[s..s + fr.head_extra_len as usize] {
                if !self.eval_pred(pred, node, None, &[]) {
                    return false;
                }
            }
        }
        if fr.steps_len == 0 {
            return true;
        }
        let mut cursor = parents.len();
        let ss = fr.steps_start as usize;
        for step in &self.step_pool[ss..ss + fr.steps_len as usize] {
            match step.combinator {
                Combinator::Child => {
                    if cursor == 0 {
                        return false;
                    }
                    cursor -= 1;
                    if !self.eval_compound(step.compound_start, step.compound_len, &parents[cursor], None, &[]) {
                        return false;
                    }
                }
                Combinator::Descendant => {
                    let mut found = false;
                    while cursor > 0 {
                        cursor -= 1;
                        if self.eval_compound(step.compound_start, step.compound_len, &parents[cursor], None, &[]) {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        return false;
                    }
                }
                Combinator::Adjacent => {
                    return false;
                }
            }
        }
        true
    }

    #[inline(always)]
    fn matches_rule_tree(
        &self,
        fr: &FlatRule,
        node: &MatchNode<'_>,
        nodes: &[MatchNode<'_>],
        ancestors: &[u32],
        prev_sibling: Option<u32>,
    ) -> bool {
        if fr.head_extra_len != 0 {
            let s = fr.head_extra_start as usize;
            for &pred in &self.pred_pool[s..s + fr.head_extra_len as usize] {
                if !self.eval_pred(pred, node, Some(nodes), ancestors) {
                    return false;
                }
            }
        }
        if fr.steps_len == 0 {
            return true;
        }
        let mut anc_cursor = ancestors.len();
        let mut cur_prev = prev_sibling;
        let ss = fr.steps_start as usize;
        for step in &self.step_pool[ss..ss + fr.steps_len as usize] {
            match step.combinator {
                Combinator::Adjacent => {
                    let Some(sib_idx) = cur_prev else {
                        return false;
                    };
                    let sib = &nodes[sib_idx as usize];
                    if !self.eval_compound(step.compound_start, step.compound_len, sib, Some(nodes), ancestors) {
                        return false;
                    }
                    cur_prev = None;
                }
                Combinator::Child => {
                    if anc_cursor == 0 {
                        return false;
                    }
                    anc_cursor -= 1;
                    let anc = &nodes[ancestors[anc_cursor] as usize];
                    if !self.eval_compound(step.compound_start, step.compound_len, anc, Some(nodes), &ancestors[..anc_cursor]) {
                        return false;
                    }
                    cur_prev = None;
                }
                Combinator::Descendant => {
                    let mut found = false;
                    while anc_cursor > 0 {
                        anc_cursor -= 1;
                        let anc = &nodes[ancestors[anc_cursor] as usize];
                        if self.eval_compound(step.compound_start, step.compound_len, anc, Some(nodes), &ancestors[..anc_cursor]) {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        return false;
                    }
                    cur_prev = None;
                }
            }
        }
        true
    }

    #[inline(always)]
    fn eval_compound(
        &self,
        start: u32,
        len: u16,
        node: &MatchNode<'_>,
        nodes: Option<&[MatchNode<'_>]>,
        ancestors: &[u32],
    ) -> bool {
        if len == 0 {
            return true;
        }
        let s = start as usize;
        for &pred in &self.pred_pool[s..s + len as usize] {
            if !self.eval_pred(pred, node, nodes, ancestors) {
                return false;
            }
        }
        true
    }

    #[inline(always)]
    fn eval_pred(
        &self,
        pred: FlatPred,
        node: &MatchNode<'_>,
        nodes: Option<&[MatchNode<'_>]>,
        ancestors: &[u32],
    ) -> bool {
        match pred {
            FlatPred::Any => true,
            FlatPred::IdExact(sym) => node.id_sym == Some(sym),
            FlatPred::IdPrefix(off, len) => {
                let needle = &self.str_pool[off as usize..(off as usize + len as usize)];
                node.id_str.as_bytes().starts_with(needle)
            }
            FlatPred::IdSuffix(off, len) => {
                let needle = &self.str_pool[off as usize..(off as usize + len as usize)];
                node.id_str.as_bytes().ends_with(needle)
            }
            FlatPred::IdContains(off, len) => {
                let needle = &self.str_pool[off as usize..(off as usize + len as usize)];
                bytes_contains(node.id_str.as_bytes(), needle)
            }
            FlatPred::Class(sym) => node.classes.contains(&sym),
            FlatPred::Role(sym) => node.role == Some(sym),
            FlatPred::Label(sym) => node.label == Some(sym),
            FlatPred::ViewTag(sym) => node.view_tag == Some(sym),
            FlatPred::LeylineTag(sym) => node.leyline_tag == Some(sym),
            FlatPred::DataAttr { key, value } => node
                .data_attrs
                .iter()
                .any(|&(k, v)| k == key && (value.is_none() || value == Some(v))),
            FlatPred::StateMask(mask) => (node.state_flags & mask) == mask,
            FlatPred::FirstChild => node.sibling_index == 1,
            FlatPred::LastChild => node.sibling_index == node.sibling_count && node.sibling_count > 0,
            FlatPred::NthChild { a, b } => matches_nth_child(a, b, node.sibling_index),
            FlatPred::Not(inner_idx) => {
                !self.eval_pred(self.pred_pool[inner_idx as usize], node, nodes, ancestors)
            }
            FlatPred::Has(sel_idx) => {
                let Some(tree) = nodes else {
                    return false;
                };
                self.eval_has(&self.sel_pool[sel_idx as usize], node, tree)
            }
        }
    }

    fn eval_has(&self, sel: &FlatSelector, anchor: &MatchNode<'_>, tree: &[MatchNode<'_>]) -> bool {
        if sel.anchor_child_only {
            for &child_idx in anchor.children {
                let child = &tree[child_idx as usize];
                if self.eval_compound(sel.head_start, sel.head_len, child, Some(tree), &[]) {
                    return true;
                }
            }
            return false;
        }
        if anchor.children.is_empty() {
            return false;
        }
        let mut stack: SmallVec<[(&[u32], usize); 32]> = SmallVec::new();
        let mut ancestors: SmallVec<[u32; 32]> = SmallVec::new();
        stack.push((anchor.children, 0));

        while let Some((children, next)) = stack.last_mut() {
            if *next >= children.len() {
                stack.pop();
                if !stack.is_empty() {
                    ancestors.pop();
                }
                continue;
            }
            let cur_idx = children[*next];
            *next += 1;
            let cur = &tree[cur_idx as usize];
            if self.eval_compound(sel.head_start, sel.head_len, cur, Some(tree), &ancestors)
                && (sel.steps_len == 0 || self.match_has_chain(sel, &ancestors, tree))
            {
                return true;
            }
            if !cur.children.is_empty() {
                ancestors.push(cur_idx);
                stack.push((cur.children, 0));
            }
        }
        false
    }

    fn match_has_chain(
        &self,
        sel: &FlatSelector,
        ancestors: &[u32],
        tree: &[MatchNode<'_>],
    ) -> bool {
        let mut anc_cursor = ancestors.len();
        let ss = sel.steps_start as usize;
        for step in &self.step_pool[ss..ss + sel.steps_len as usize] {
            match step.combinator {
                Combinator::Child => {
                    if anc_cursor == 0 {
                        return false;
                    }
                    anc_cursor -= 1;
                    let anc = &tree[ancestors[anc_cursor] as usize];
                    if !self.eval_compound(
                        step.compound_start,
                        step.compound_len,
                        anc,
                        Some(tree),
                        &ancestors[..anc_cursor],
                    ) {
                        return false;
                    }
                }
                Combinator::Descendant => {
                    let mut found = false;
                    while anc_cursor > 0 {
                        anc_cursor -= 1;
                        let anc = &tree[ancestors[anc_cursor] as usize];
                        if self.eval_compound(
                            step.compound_start,
                            step.compound_len,
                            anc,
                            Some(tree),
                            &ancestors[..anc_cursor],
                        ) {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        return false;
                    }
                }
                Combinator::Adjacent => return false,
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy)]
enum BucketType {
    IdExact(SymbolId),
    IdPrefix(SymbolId),
    IdSuffix(SymbolId),
    ViewTag(SymbolId),
    LeylineTag(SymbolId),
    Role(SymbolId),
    Label(SymbolId),
    Class(SymbolId),
    DataAttr(SymbolId),
    IdContains,
    Wildcard,
}

impl BucketType {
    #[inline(always)]
    fn priority(self) -> u8 {
        match self {
            Self::IdExact(_) => 10,
            Self::IdPrefix(_) => 9,
            Self::IdSuffix(_) => 8,
            Self::ViewTag(_) => 7,
            Self::LeylineTag(_) => 6,
            Self::Role(_) => 5,
            Self::Label(_) => 4,
            Self::Class(_) => 3,
            Self::DataAttr(_) => 2,
            Self::IdContains => 1,
            Self::Wildcard => 0,
        }
    }

    #[inline(always)]
    fn guaranteed_by_bucket(self) -> bool {
        matches!(
            self,
            Self::IdExact(_)
                | Self::IdPrefix(_)
                | Self::IdSuffix(_)
                | Self::ViewTag(_)
                | Self::LeylineTag(_)
                | Self::Role(_)
                | Self::Label(_)
                | Self::Class(_)
        )
    }
}

fn select_best_head_predicate(
    head: &SelectorCompound,
    id_contains_sym: Option<SymbolId>,
) -> (Option<usize>, BucketType) {
    let mut best_idx = None;
    let mut best = BucketType::Wildcard;
    for (i, pred) in head.predicates.iter().enumerate() {
        let candidate = match pred {
            SelectorPredicate::IdExact(s) => BucketType::IdExact(*s),
            SelectorPredicate::IdPrefix(s) => BucketType::IdPrefix(*s),
            SelectorPredicate::IdSuffix(s) => BucketType::IdSuffix(*s),
            SelectorPredicate::ViewTag(s) => BucketType::ViewTag(*s),
            SelectorPredicate::LeylineTag(s) => BucketType::LeylineTag(*s),
            SelectorPredicate::Role(s) => BucketType::Role(*s),
            SelectorPredicate::Label(s) => BucketType::Label(*s),
            SelectorPredicate::Class(s) => BucketType::Class(*s),
            SelectorPredicate::DataAttr { key, .. } if Some(*key) == id_contains_sym => {
                BucketType::IdContains
            }
            SelectorPredicate::DataAttr { key, .. } => BucketType::DataAttr(*key),
            _ => continue,
        };
        if candidate.priority() > best.priority() {
            best = candidate;
            best_idx = Some(i);
        }
    }
    (best_idx, best)
}

fn lower_pred(
    pred: &SelectorPredicate,
    interner: &SymbolInterner,
    id_contains_sym: Option<SymbolId>,
    str_pool: &mut Vec<u8>,
    pred_pool: &mut Vec<FlatPred>,
    step_pool: &mut Vec<FlatStep>,
    sel_pool: &mut Vec<FlatSelector>,
) -> FlatPred {
    match pred {
        SelectorPredicate::Any => FlatPred::Any,
        SelectorPredicate::IdExact(s) => FlatPred::IdExact(*s),
        SelectorPredicate::IdPrefix(s) => {
            let bytes = interner.resolve(*s).unwrap_or("").as_bytes();
            let off = str_pool.len() as u32;
            str_pool.extend_from_slice(bytes);
            FlatPred::IdPrefix(off, bytes.len() as u16)
        }
        SelectorPredicate::IdSuffix(s) => {
            let bytes = interner.resolve(*s).unwrap_or("").as_bytes();
            let off = str_pool.len() as u32;
            str_pool.extend_from_slice(bytes);
            FlatPred::IdSuffix(off, bytes.len() as u16)
        }
        SelectorPredicate::Class(s) => FlatPred::Class(*s),
        SelectorPredicate::Role(s) => FlatPred::Role(*s),
        SelectorPredicate::Label(s) => FlatPred::Label(*s),
        SelectorPredicate::ViewTag(s) => FlatPred::ViewTag(*s),
        SelectorPredicate::LeylineTag(s) => FlatPred::LeylineTag(*s),
        SelectorPredicate::DataAttr { key, value } => {
            if Some(*key) == id_contains_sym {
                let bytes = value
                    .and_then(|v| interner.resolve(v))
                    .unwrap_or("")
                    .as_bytes();
                let off = str_pool.len() as u32;
                str_pool.extend_from_slice(bytes);
                FlatPred::IdContains(off, bytes.len() as u16)
            } else {
                FlatPred::DataAttr {
                    key: *key,
                    value: *value,
                }
            }
        }
        SelectorPredicate::PseudoHover => FlatPred::StateMask(state_flags::HOVER),
        SelectorPredicate::PseudoActive => FlatPred::StateMask(state_flags::ACTIVE),
        SelectorPredicate::PseudoFocus => FlatPred::StateMask(state_flags::FOCUS),
        SelectorPredicate::PseudoChecked => FlatPred::StateMask(state_flags::CHECKED),
        SelectorPredicate::PseudoDisabled => FlatPred::StateMask(state_flags::DISABLED),
        SelectorPredicate::PseudoFirstChild => FlatPred::FirstChild,
        SelectorPredicate::PseudoLastChild => FlatPred::LastChild,
        SelectorPredicate::NthChild { a, b } => FlatPred::NthChild { a: *a, b: *b },
        SelectorPredicate::Not(inner) => {
            let fp = lower_pred(inner, interner, id_contains_sym, str_pool, pred_pool, step_pool, sel_pool);
            let idx = pred_pool.len() as u32;
            pred_pool.push(fp);
            FlatPred::Not(idx)
        }
        SelectorPredicate::Has(inner) => {
            let fs = lower_selector(inner, interner, id_contains_sym, str_pool, pred_pool, step_pool, sel_pool);
            let idx = sel_pool.len() as u32;
            sel_pool.push(fs);
            FlatPred::Has(idx)
        }
    }
}

fn lower_selector(
    sel: &CompiledSelector,
    interner: &SymbolInterner,
    id_contains_sym: Option<SymbolId>,
    str_pool: &mut Vec<u8>,
    pred_pool: &mut Vec<FlatPred>,
    step_pool: &mut Vec<FlatStep>,
    sel_pool: &mut Vec<FlatSelector>,
) -> FlatSelector {
    let mut head_preds = Vec::new();
    for p in &sel.head.predicates {
        if matches!(p, SelectorPredicate::Any) {
            continue;
        }
        let fp = lower_pred(p, interner, id_contains_sym, str_pool, pred_pool, step_pool, sel_pool);
        head_preds.push(fp);
    }
    let head_start = pred_pool.len() as u32;
    let head_len = head_preds.len() as u16;
    pred_pool.extend_from_slice(&head_preds);

    let anchor_child_only = sel.chain.len() == 1
        && matches!(sel.chain[0].0, Combinator::Child)
        && sel.chain[0].1.predicates.iter().all(|p| matches!(p, SelectorPredicate::Any));

    let (steps_start, steps_len) = if anchor_child_only {
        (0, 0)
    } else {
        lower_chain(
            &sel.chain,
            interner,
            id_contains_sym,
            str_pool,
            pred_pool,
            step_pool,
            sel_pool,
        )
    };

    FlatSelector {
        head_start,
        head_len,
        steps_start,
        steps_len,
        anchor_child_only,
    }
}

fn lower_chain(
    chain: &[(Combinator, SelectorCompound)],
    interner: &SymbolInterner,
    id_contains_sym: Option<SymbolId>,
    str_pool: &mut Vec<u8>,
    pred_pool: &mut Vec<FlatPred>,
    step_pool: &mut Vec<FlatStep>,
    sel_pool: &mut Vec<FlatSelector>,
) -> (u32, u16) {
    let mut lowered = Vec::with_capacity(chain.len());
    for (comb, comp) in chain {
        let mut comp_preds = Vec::new();
        for p in &comp.predicates {
            if matches!(p, SelectorPredicate::Any) {
                continue;
            }
            let fp = lower_pred(p, interner, id_contains_sym, str_pool, pred_pool, step_pool, sel_pool);
            comp_preds.push(fp);
        }
        let cs = pred_pool.len() as u32;
        let cl = comp_preds.len() as u16;
        pred_pool.extend_from_slice(&comp_preds);
        lowered.push(FlatStep {
            combinator: *comb,
            compound_start: cs,
            compound_len: cl,
        });
    }
    let start = step_pool.len() as u32;
    let len = lowered.len() as u16;
    step_pool.extend_from_slice(&lowered);
    (start, len)
}

#[inline(always)]
fn matches_nth_child(a: i32, b: i32, index_1based: u32) -> bool {
    if index_1based == 0 {
        return false;
    }
    let diff = index_1based as i32 - b;
    if a == 0 {
        diff == 0
    } else {
        diff % a == 0 && diff / a >= 0
    }
}

#[inline(always)]
fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[inline(always)]
fn insertion_sort_u32(slice: &mut [u32]) {
    for i in 1..slice.len() {
        let key = slice[i];
        let mut j = i;
        while j > 0 && slice[j - 1] > key {
            slice[j] = slice[j - 1];
            j -= 1;
        }
        slice[j] = key;
    }
}
