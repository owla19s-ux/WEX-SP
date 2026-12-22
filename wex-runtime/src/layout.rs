//! Row-major rectangular sites. Enumerate subsets by size and then by
//! lexicographic site index, without materializing earlier layouts.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    columns: usize,
    min_nodes: usize,
    max_nodes: usize,
}

fn choose(n: usize, k: usize) -> u64 {
    if k > n { return 0; }
    // At most 32 sites, so the intermediate products also fit in u64.
    (1..=k).fold(1, |v, i| v * (n + 1 - i) as u64 / i as u64)
}

impl Layout {
    fn sites(&self, base: &Value) -> io::Result<(Vec<usize>, Vec<usize>)> {
        let nodes = base["nodes"].as_array().ok_or_else(bad)?;
        let observers = base["observers"].as_array().ok_or_else(bad)?;
        if base["format"] != "fixed-pulse-v1" || base["edges"] != json!([])
            || !(1..=32).contains(&nodes.len()) || self.columns == 0
            || nodes.len() % self.columns != 0 || self.max_nodes > nodes.len()
            || self.min_nodes > self.max_nodes {
            return Err(bad());
        }
        let (fixed, optional): (Vec<_>, Vec<_>) = (0..nodes.len()).partition(|&i|
            nodes[i] == base["source"] || observers.contains(&nodes[i]));
        if self.min_nodes < fixed.len() { return Err(bad()); }
        Ok((fixed, optional))
    }

    pub(super) fn width(&self, base: &Value) -> io::Result<u64> {
        let (fixed, optional) = self.sites(base)?;
        Ok((self.min_nodes..=self.max_nodes)
            .map(|size| choose(optional.len(), size - fixed.len())).sum())
    }

    fn graph(&self, base: &Value, mut rank: u64) -> io::Result<Value> {
        let (mut sites, optional) = self.sites(base)?;
        let mut k = self.min_nodes - sites.len();
        while k + sites.len() <= self.max_nodes {
            let count = choose(optional.len(), k);
            if rank < count { break; }
            rank -= count;
            k += 1;
        }
        for (index, &site) in optional.iter().enumerate() {
            if k == 0 { break; }
            let count = choose(optional.len() - index - 1, k - 1);
            if rank < count {
                sites.push(site);
                k -= 1;
            } else {
                rank -= count;
            }
        }
        if k != 0 { return Err(bad()); }
        sites.sort_unstable();
        let names = &base["nodes"];
        let mut edges = Vec::new();
        for &i in &sites {
            for &j in &sites {
                let distance = (i / self.columns).abs_diff(j / self.columns)
                    + (i % self.columns).abs_diff(j % self.columns);
                if distance == 1 {
                    edges.push(json!({"from":names[i],"to":names[j],"weight":1}));
                }
            }
        }
        let mut graph = base.clone();
        graph["nodes"] = Value::Array(sites.iter().map(|&i| names[i].clone()).collect());
        graph["edges"] = Value::Array(edges);
        Ok(graph)
    }

    pub(super) fn snapshots(&self, plan: &Plan, start: u64, len: u64) -> io::Result<Vec<String>> {
        if !(1..=64).contains(&len) { return Err(bad()); }
        let width = self.width(&plan.base)?;
        let mut result = Vec::new();
        let (mut input, mut expanded) = (0, 0);
        for i in start..start + len {
            let graph = self.graph(&plan.base, i % width)?;
            let amount = plan.amounts[(i / width) as usize];
            let raw = serde_json::to_string(&json!({"base":graph,"cases":[{"amount":amount}]}))?;
            input += raw.len();
            if input > graph::MAX_CONFIG_BYTES {
                return Err(io::Error::other("layout batch exceeds 256 KiB; reduce batch_size"));
            }
            let snapshot = graph::batch_snapshots(&raw).map_err(io::Error::other)?
                .pop().ok_or_else(bad)?;
            expanded += snapshot.len();
            if expanded > 1024 * 1024 { return Err(bad()); }
            result.push(snapshot);
        }
        Ok(result)
    }
}
