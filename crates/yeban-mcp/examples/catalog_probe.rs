use serde_json::Value;

fn bytes(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(0, |b| b.len())
}

fn main() {
    let catalog = yeban_mcp::tools::catalog();
    let total = bytes(&catalog);
    println!("catalog_bytes={total}");
    let tools = catalog["tools"].as_array().expect("tools");
    let (mut in_b, mut out_b, mut desc_b, mut ann_b) = (0usize, 0usize, 0usize, 0usize);
    let mut rows: Vec<(usize, usize, usize, usize, usize, String)> = Vec::new();
    for t in tools {
        let i = bytes(&t["inputSchema"]);
        let o = t.get("outputSchema").map_or(0, bytes);
        let d = bytes(&t["description"]);
        let a = bytes(&t["annotations"]);
        in_b += i;
        out_b += o;
        desc_b += d;
        ann_b += a;
        rows.push((
            bytes(t),
            i,
            o,
            d,
            a,
            t["name"].as_str().unwrap_or("?").to_owned(),
        ));
    }
    println!("totals input={in_b} output={out_b} desc={desc_b} annotations={ann_b}");
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    for (sz, i, o, d, a, name) in rows.iter().take(20) {
        println!("{sz:6} in={i:5} out={o:5} desc={d:4} ann={a:4} {name}");
    }
    // Biggest description leaves anywhere in input schemas (deep walk)
    let mut leaves: Vec<(usize, String, String)> = Vec::new();
    for t in tools {
        collect(
            &t["inputSchema"],
            t["name"].as_str().unwrap_or("?"),
            &mut leaves,
        );
    }
    leaves.sort_by_key(|x| std::cmp::Reverse(x.0));
    println!("-- top inputSchema descriptions --");
    for (n, name, s) in leaves.iter().take(25) {
        println!("{n:4} {name}: {}", s.chars().take(90).collect::<String>());
    }
}

fn collect(v: &Value, tool: &str, out: &mut Vec<(usize, String, String)>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get("description") {
                out.push((s.chars().count(), tool.to_owned(), s.clone()));
            }
            for c in m.values() {
                collect(c, tool, out);
            }
        }
        Value::Array(a) => {
            for c in a {
                collect(c, tool, out);
            }
        }
        _ => {}
    }
}
