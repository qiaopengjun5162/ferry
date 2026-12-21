//! 证明诚实门禁（借鉴 factseal 的 proof-honesty / xtask proof-check）：
//! 把「用户承诺 ↔ 证据台账 ↔ 源码/结果 ↔ 文档台账块」四方对齐，fail-closed。
//!
//! 检查项：
//! - promises.tsv / ledger.tsv 表头与字段完整；承诺证据必须存在且无孤儿证据；
//! - 状态 `PROVED` 至少有一条 Kani 或 Lean 证明证据；
//! - Kani：源码有 `#[kani::proof]` harness、结果 `PASS` 且源码 sha256 与当前一致；
//! - Lean：`theorem` 存在、无 `sorry/admit/axiom`、`#print axioms` 只含核心标准公理；
//! - parity：对账表数据行数 == 台账 count；
//! - docs/connection.md 的生成块与 TSV 重新生成的结果逐字一致；
//! - 负向样本：7+ 种篡改都必须让门禁变红（防止门禁永远不会失败）。

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

const BEGIN_MARK: &str = "<!-- connection-proofs:begin (generated from proofs/promises.tsv + proofs/ledger.tsv by just proof-honesty --write; do not edit by hand) -->";
const END_MARK: &str = "<!-- connection-proofs:end -->";

const PROMISE_HEADER: [&str; 5] = ["id", "level", "status", "promise", "evidence"];
const LEDGER_HEADER: [&str; 6] = ["id", "kind", "ref", "file", "count", "statement"];
const KANI_HEADER: [&str; 5] = ["harness", "status", "source_sha", "wall_s", "kani_version"];
const EXPECTED_KANI: &str = "proofs/expected_kani.json";
const RECEIPT_JSON: &str = "proofs/proof-receipt.json";
/// 证明收据绑定的文件：源码、Kani/Lean 规格、对账表、台账、gaps 任一变化都必须重签。
const RECEIPT_FILES: [&str; 10] = [
    "src/device/attach.rs",
    "proofs/connection_kani.rs",
    "proofs/promises.tsv",
    "proofs/ledger.tsv",
    "proofs/expected_kani.json",
    "proofs/gaps.json",
    "formal/connection/ConnectionSpec.lean",
    "formal/connection/Parity.lean",
    "formal/connection/axioms.txt",
    "formal/connection/parity_table.csv",
];

#[derive(Debug, Clone)]
struct LedgerRow {
    id: String,
    kind: String,
    ref_name: String,
    file: String,
    count: usize,
    statement: String,
}

#[derive(Debug, Clone)]
struct PromiseRow {
    id: String,
    level: String,
    status: String,
    promise: String,
    evidence: Vec<String>,
}

fn read_tsv(text: &str, expected: &[&str]) -> Result<Vec<Vec<String>>, String> {
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    let header = lines.next().ok_or_else(|| "TSV 为空".to_string())?;
    let header: Vec<&str> = header.split('\t').collect();
    if header != expected {
        return Err(format!("表头应为 {expected:?}，实际 {header:?}"));
    }
    let mut rows = Vec::new();
    for (i, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<String> = line.split('\t').map(str::to_string).collect();
        if cols.len() != expected.len() {
            return Err(format!(
                "第 {} 行应有 {} 列，实际 {} 列：{line}",
                i + 2,
                expected.len(),
                cols.len()
            ));
        }
        rows.push(cols);
    }
    Ok(rows)
}

fn parse_promises(text: &str) -> Result<Vec<PromiseRow>, String> {
    let rows = read_tsv(text, &PROMISE_HEADER)?;
    let mut out = Vec::new();
    for r in rows {
        let evidence: Vec<String> = r[4]
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        out.push(PromiseRow {
            id: r[0].clone(),
            level: r[1].clone(),
            status: r[2].clone(),
            promise: r[3].clone(),
            evidence,
        });
    }
    Ok(out)
}

fn parse_ledger(text: &str) -> Result<Vec<LedgerRow>, String> {
    let rows = read_tsv(text, &LEDGER_HEADER)?;
    let mut out = Vec::new();
    for r in rows {
        let count = if r[4] == "-" {
            0
        } else {
            r[4].parse::<usize>()
                .map_err(|_| format!("count 不是数字：{}", r[4]))?
        };
        out.push(LedgerRow {
            id: r[0].clone(),
            kind: r[1].clone(),
            ref_name: r[2].clone(),
            file: r[3].clone(),
            count,
            statement: r[5].clone(),
        });
    }
    Ok(out)
}

fn parse_kani(text: &str) -> Result<Vec<Vec<String>>, String> {
    read_tsv(text, &KANI_HEADER)
}

fn source_hash(root: &Path) -> Result<String, String> {
    let a = fs::read(root.join("src/device/attach.rs"))
        .map_err(|e| format!("读不到 src/device/attach.rs: {e}"))?;
    let b = fs::read(root.join("proofs/connection_kani.rs"))
        .map_err(|e| format!("读不到 proofs/connection_kani.rs: {e}"))?;
    let mut h = Sha256::new();
    h.update(&a);
    h.update(&b);
    Ok(h.finalize().iter().map(|x| format!("{x:02x}")).collect())
}

fn sha256_hex_file(root: &Path, rel: &str) -> Result<String, String> {
    let bytes = fs::read(root.join(rel)).map_err(|e| format!("读不到 {rel}：{e}"))?;
    let mut h = Sha256::new();
    h.update(&bytes);
    Ok(h.finalize().iter().map(|x| format!("{x:02x}")).collect())
}

/// 从 Kani 源码里扫出所有 `fn proof_*` harness 名字。
fn scan_kani_harnesses(src: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in src.lines() {
        if let Some(pos) = line.find("fn proof_") {
            let name: String = line[pos + 3..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.insert(name);
            }
        }
    }
    out
}

fn render_block(promises: &[PromiseRow], ledger: &[LedgerRow]) -> String {
    let mut s = String::new();
    s.push_str(BEGIN_MARK);
    s.push('\n');
    s.push_str("| ID | 层级 | 状态 | 承诺 | 证据 |\n");
    s.push_str("|---|---|---|---|---|\n");
    for p in promises {
        s.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            p.id,
            p.level,
            p.status,
            p.promise,
            p.evidence.join(", ")
        ));
    }
    let statuses = ["PROVED", "TESTED", "HEURISTIC"];
    let status_counts: Vec<String> = statuses
        .iter()
        .map(|st| {
            let n = promises.iter().filter(|p| p.status == *st).count();
            format!("{st} {n}")
        })
        .collect();
    let kinds = ["kani", "lean", "parity", "test", "manual"];
    let kind_counts: Vec<String> = kinds
        .iter()
        .map(|k| {
            let n = ledger.iter().filter(|r| r.kind == *k).count();
            format!("{k} {n}")
        })
        .collect();
    s.push_str(&format!(
        "- 账本合计：承诺 {} 条（{}）；证据 {} 条（{}）。\n",
        promises.len(),
        status_counts.join(" / "),
        ledger.len(),
        kind_counts.join(" / ")
    ));
    s.push_str(END_MARK);
    s
}

fn extract_doc_block(docs: &str) -> Option<&str> {
    let start = docs.find(BEGIN_MARK)?;
    let rest = &docs[start..];
    let end = rest.find(END_MARK)? + END_MARK.len();
    Some(&rest[..end])
}

fn replace_doc_block(docs: &str, block: &str) -> Result<String, String> {
    let start = docs
        .find(BEGIN_MARK)
        .ok_or_else(|| "docs/connection.md 缺开始标记".to_string())?;
    let rest = &docs[start..];
    let end = rest
        .find(END_MARK)
        .map(|i| start + i + END_MARK.len())
        .ok_or_else(|| "docs/connection.md 缺结束标记".to_string())?;
    Ok(format!("{}{}{}", &docs[..start], block, &docs[end..]))
}

fn has_symbol(content: &str, prefix: &str, name: &str) -> bool {
    content.contains(&format!("{prefix}{name}"))
}

fn leans_has_forbidden(content: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for token in ["sorry", "admit", "axiom"] {
        let found = content
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|w| w == token);
        if found {
            hits.push(token.to_string());
        }
    }
    hits
}

fn check_repo(root: &Path) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let must_read = |rel: &str, errors: &mut Vec<String>| -> Option<String> {
        match fs::read_to_string(root.join(rel)) {
            Ok(t) => Some(t),
            Err(e) => {
                errors.push(format!("{rel} 读不到：{e}"));
                None
            }
        }
    };
    let Some(promises_text) = must_read("proofs/promises.tsv", &mut errors) else {
        return Err(errors);
    };
    let Some(ledger_text) = must_read("proofs/ledger.tsv", &mut errors) else {
        return Err(errors);
    };
    let Some(kani_text) = must_read("proofs/kani_results.tsv", &mut errors) else {
        return Err(errors);
    };
    let Some(docs_text) = must_read("docs/connection.md", &mut errors) else {
        return Err(errors);
    };
    let Some(gaps_text) = must_read("proofs/gaps.json", &mut errors) else {
        return Err(errors);
    };
    let Some(expected_text) = must_read(EXPECTED_KANI, &mut errors) else {
        return Err(errors);
    };
    let Some(receipt_text) = must_read(RECEIPT_JSON, &mut errors) else {
        return Err(errors);
    };

    let promises = match parse_promises(&promises_text) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("proofs/promises.tsv: {e}"));
            Vec::new()
        }
    };
    let ledger = match parse_ledger(&ledger_text) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("proofs/ledger.tsv: {e}"));
            Vec::new()
        }
    };
    let kani_rows = match parse_kani(&kani_text) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("proofs/kani_results.tsv: {e}"));
            Vec::new()
        }
    };

    // expected_kani.json：每个 harness 必须有期望结论，缺记录 = UNVERIFIED（不通过）。
    let mut expected_harnesses: HashSet<String> = HashSet::new();
    match serde_json::from_str::<serde_json::Value>(&expected_text) {
        Ok(v) => match v.get("harnesses").and_then(|h| h.as_array()) {
            Some(arr) if !arr.is_empty() => {
                for (i, item) in arr.iter().enumerate() {
                    let name = item.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    let expected = item.get("expected").and_then(|x| x.as_str()).unwrap_or("");
                    if name.trim().is_empty() {
                        errors.push(format!(
                            "proofs/expected_kani.json: harnesses[{i}].name 为空"
                        ));
                        continue;
                    }
                    if !expected_harnesses.insert(name.to_string()) {
                        errors.push(format!("proofs/expected_kani.json: harness 重复：{name}"));
                    }
                    if !["PASS", "INTRACTABLE"].contains(&expected) {
                        errors.push(format!(
                            "proofs/expected_kani.json: {name} 的 expected 应为 PASS/INTRACTABLE，实际 {expected}"
                        ));
                    }
                    if expected == "INTRACTABLE" && !gaps_text.contains(name) {
                        errors.push(format!(
                            "proofs/expected_kani.json: {name} 标 INTRACTABLE 但 gaps.json 没有对应说明"
                        ));
                    }
                }
            }
            _ => errors.push("proofs/expected_kani.json: harnesses 必须是非空数组".into()),
        },
        Err(e) => errors.push(format!("proofs/expected_kani.json 解析失败：{e}")),
    }
    let kani_src = fs::read_to_string(root.join("proofs/connection_kani.rs")).unwrap_or_default();
    let source_harnesses = scan_kani_harnesses(&kani_src);
    for h in &expected_harnesses {
        if !source_harnesses.contains(h) {
            errors.push(format!(
                "proofs/expected_kani.json 登记了不存在的 harness `{h}`"
            ));
        }
    }
    for h in &source_harnesses {
        if !expected_harnesses.contains(h) {
            errors.push(format!(
                "proofs/connection_kani.rs 有未登记的 harness `{h}`（补进 expected_kani.json）"
            ));
        }
    }

    // gaps.json + 允许的核心公理
    let mut allowed_axioms: HashSet<String> = HashSet::new();
    match serde_json::from_str::<serde_json::Value>(&gaps_text) {
        Ok(v) => {
            let axioms = v.get("allowed_core_axioms").and_then(|a| a.as_array());
            match axioms {
                Some(arr) => {
                    for a in arr {
                        match a.as_str() {
                            Some(s) if !s.is_empty() => {
                                allowed_axioms.insert(s.to_string());
                            }
                            _ => errors.push("proofs/gaps.json: allowed_core_axioms 有空项".into()),
                        }
                    }
                    if allowed_axioms.is_empty() {
                        errors.push("proofs/gaps.json: allowed_core_axioms 不能为空".into());
                    }
                }
                None => errors.push("proofs/gaps.json: 缺 allowed_core_axioms".into()),
            }
            match v.get("gaps").and_then(|g| g.as_array()) {
                Some(arr) if !arr.is_empty() => {
                    let mut seen = HashSet::new();
                    for (i, g) in arr.iter().enumerate() {
                        for key in ["id", "scope", "statement", "mitigation"] {
                            let ok = g
                                .get(key)
                                .and_then(|x| x.as_str())
                                .is_some_and(|s| !s.trim().is_empty());
                            if !ok {
                                errors
                                    .push(format!("proofs/gaps.json: gaps[{i}].{key} 缺失或为空"));
                            }
                        }
                        if let Some(id) = g.get("id").and_then(|x| x.as_str())
                            && !seen.insert(id.to_string())
                        {
                            errors.push(format!("proofs/gaps.json: gap id 重复：{id}"));
                        }
                    }
                }
                _ => errors.push("proofs/gaps.json: gaps 必须是非空数组".into()),
            }
        }
        Err(e) => errors.push(format!("proofs/gaps.json 解析失败：{e}")),
    }

    // Lean 文件禁止 sorry/admit/axiom
    let lean_dir = root.join("formal/connection");
    match fs::read_dir(&lean_dir) {
        Ok(rd) => {
            for ent in rd.flatten() {
                let path = ent.path();
                if path.extension().is_some_and(|e| e == "lean")
                    && let Ok(content) = fs::read_to_string(&path)
                {
                    for tok in leans_has_forbidden(&content) {
                        errors.push(format!("{}: 出现禁止的 `{tok}`", path.display()));
                    }
                }
            }
        }
        Err(e) => errors.push(format!("formal/connection 读不到：{e}")),
    }

    // 台账索引、重复检查
    let mut ledger_map: HashMap<String, LedgerRow> = HashMap::new();
    for row in &ledger {
        if row.statement.trim().is_empty() {
            errors.push(format!("proofs/ledger.tsv: {} 的 statement 为空", row.id));
        }
        if ledger_map.insert(row.id.clone(), row.clone()).is_some() {
            errors.push(format!("proofs/ledger.tsv: 证据 id 重复：{}", row.id));
        }
    }

    let mut referenced: HashSet<String> = HashSet::new();
    let mut promise_ids: HashSet<String> = HashSet::new();
    for p in &promises {
        if !promise_ids.insert(p.id.clone()) {
            errors.push(format!("proofs/promises.tsv: 承诺 id 重复：{}", p.id));
        }
        if !["PROVED", "TESTED", "HEURISTIC"].contains(&p.status.as_str()) {
            errors.push(format!(
                "{}: 状态必须是 PROVED/TESTED/HEURISTIC，实际 {}",
                p.id, p.status
            ));
        }
        if p.evidence.is_empty() {
            errors.push(format!("{}: 证据为空（无证据不得算通过）", p.id));
        }
        let mut has_proof = false;
        for ev in &p.evidence {
            referenced.insert(ev.clone());
            match ledger_map.get(ev) {
                Some(row) => {
                    if row.kind == "kani" || row.kind == "lean" {
                        has_proof = true;
                    }
                }
                None => errors.push(format!("{}: 证据 {ev} 不存在于 ledger.tsv", p.id)),
            }
        }
        if p.status == "PROVED" && !has_proof {
            errors.push(format!(
                "{}: 标成 PROVED 但没有任何 Kani/Lean 证明证据",
                p.id
            ));
        }
    }

    // Kani 结果索引
    let current_sha = match source_hash(root) {
        Ok(sha) => Some(sha),
        Err(e) => {
            errors.push(e);
            None
        }
    };
    let mut kani_map: HashMap<String, (String, String)> = HashMap::new();
    for row in &kani_rows {
        if kani_map
            .insert(row[0].clone(), (row[1].clone(), row[2].clone()))
            .is_some()
        {
            errors.push(format!(
                "proofs/kani_results.tsv: harness {} 结果重复",
                row[0]
            ));
        }
    }
    let kani_ledger_refs: HashSet<String> = ledger
        .iter()
        .filter(|r| r.kind == "kani")
        .map(|r| r.ref_name.clone())
        .collect();
    for h in &expected_harnesses {
        if !kani_map.contains_key(h) {
            errors.push(format!(
                "proofs/expected_kani.json 登记的 harness `{h}` 没有 kani_results.tsv 记录（UNVERIFIED，不通过）"
            ));
        }
        if !kani_ledger_refs.contains(h) {
            errors.push(format!(
                "proofs/expected_kani.json 登记的 harness `{h}` 未在 ledger.tsv 登记"
            ));
        }
    }
    for h in kani_map.keys() {
        if !expected_harnesses.contains(h) {
            errors.push(format!(
                "proofs/kani_results.tsv: harness `{h}` 未在 expected_kani.json 登记"
            ));
        }
        if !kani_ledger_refs.contains(h) {
            errors.push(format!(
                "proofs/kani_results.tsv: harness {h} 未在 ledger.tsv 登记（孤儿结果）"
            ));
        }
    }
    for r in &kani_ledger_refs {
        if !expected_harnesses.contains(r) {
            errors.push(format!(
                "proofs/ledger.tsv: Kani 证据 `{r}` 未在 expected_kani.json 登记"
            ));
        }
    }

    // 逐条核对证据
    for row in &ledger {
        if !referenced.contains(&row.id) {
            errors.push(format!(
                "proofs/ledger.tsv: 孤儿证据 {}（没有任何承诺引用）",
                row.id
            ));
        }
        if row.kind != "parity" && !root.join(&row.file).is_file() {
            errors.push(format!("{}: 证据文件不存在：{}", row.id, row.file));
            continue;
        }
        match row.kind.as_str() {
            "kani" => {
                let content = fs::read_to_string(root.join(&row.file)).unwrap_or_default();
                if !has_symbol(&content, "fn ", &row.ref_name) {
                    errors.push(format!(
                        "{}: {} 里找不到 harness `fn {}`",
                        row.id, row.file, row.ref_name
                    ));
                }
                match kani_map.get(&row.ref_name) {
                    Some((status, sha)) => {
                        if status != "PASS" {
                            errors.push(format!(
                                "{}: Kani harness {} 结果不是 PASS（是 {status}）",
                                row.id, row.ref_name
                            ));
                        }
                        if let Some(cur) = &current_sha
                            && sha != cur
                        {
                            errors.push(format!(
                                "{}: Kani 结果过期（源码 sha256 已变，重跑 just kani）",
                                row.id
                            ));
                        }
                    }
                    None => errors.push(format!(
                        "{}: kani_results.tsv 里没有 harness {} 的结果",
                        row.id, row.ref_name
                    )),
                }
            }
            "lean" => {
                let content = fs::read_to_string(root.join(&row.file)).unwrap_or_default();
                if !content.contains(&format!("theorem {}", row.ref_name)) {
                    errors.push(format!(
                        "{}: {} 里找不到 `theorem {}`",
                        row.id, row.file, row.ref_name
                    ));
                }
                let axioms = fs::read_to_string(root.join("formal/connection/axioms.txt"))
                    .unwrap_or_default();
                let line = axioms
                    .lines()
                    .find(|l| l.contains(&format!("Ferry.Connection.{}'", row.ref_name)));
                match line {
                    None => errors.push(format!(
                        "{}: axioms.txt 缺 `{}` 的 #print axioms 记录",
                        row.id, row.ref_name
                    )),
                    Some(line) => {
                        let Some(start) = line.find('[') else {
                            errors.push(format!("{}: axioms 行格式不对：{line}", row.id));
                            continue;
                        };
                        let Some(end_rel) = line[start..].find(']') else {
                            errors.push(format!("{}: axioms 行格式不对：{line}", row.id));
                            continue;
                        };
                        let list = &line[start + 1..start + end_rel];
                        for ax in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            if !allowed_axioms.contains(ax) {
                                errors.push(format!(
                                    "{}: 未登记公理 `{ax}`（允许：{:?}）",
                                    row.id, allowed_axioms
                                ));
                            }
                        }
                    }
                }
            }
            "parity" => {
                let content = fs::read_to_string(root.join(&row.file)).unwrap_or_default();
                let data_rows = content
                    .lines()
                    .skip(1)
                    .filter(|l| !l.trim().is_empty())
                    .count();
                if data_rows != row.count {
                    errors.push(format!(
                        "{}: 对账表 {} 应有 {} 行，实际 {data_rows} 行",
                        row.id, row.file, row.count
                    ));
                }
            }
            "test" => {
                let content = fs::read_to_string(root.join(&row.file)).unwrap_or_default();
                if !has_symbol(&content, "fn ", &row.ref_name) {
                    errors.push(format!(
                        "{}: {} 里找不到测试函数 `fn {}`",
                        row.id, row.file, row.ref_name
                    ));
                }
            }
            "manual" => {
                let content = fs::read_to_string(root.join(&row.file)).unwrap_or_default();
                if !content.contains(&row.ref_name) {
                    errors.push(format!(
                        "{}: {} 里找不到人工证据记录 `{}`",
                        row.id, row.file, row.ref_name
                    ));
                }
            }
            other => errors.push(format!("{}: 未知证据类型 `{other}`", row.id)),
        }
    }

    // 证明收据：源码/证明/对账表/台账任一变化都必须重签，否则 stale
    match serde_json::from_str::<serde_json::Value>(&receipt_text) {
        Ok(v) => {
            if v.get("policy_version").and_then(|x| x.as_str()) != Some("1") {
                errors.push("proofs/proof-receipt.json: policy_version 应为 \"1\"".into());
            }
            match v.get("files").and_then(|x| x.as_object()) {
                Some(files) => {
                    for rel in RECEIPT_FILES {
                        match files.get(rel).and_then(|x| x.as_str()) {
                            None => errors.push(format!(
                                "proofs/proof-receipt.json 缺 `{rel}`（跑 just proof-status 重签）"
                            )),
                            Some(want) => match sha256_hex_file(root, rel) {
                                Ok(got) if got == want => {}
                                Ok(_) => errors.push(format!(
                                    "proof-receipt.json 过期：`{rel}` 变了，跑 `just proof-status` 重签"
                                )),
                                Err(e) => errors.push(e),
                            },
                        }
                    }
                    for key in files.keys() {
                        if !RECEIPT_FILES.contains(&key.as_str()) {
                            errors
                                .push(format!("proofs/proof-receipt.json 含有未登记文件 `{key}`"));
                        }
                    }
                }
                None => errors.push("proofs/proof-receipt.json: 缺 files 对象".into()),
            }
        }
        Err(e) => errors.push(format!("proofs/proof-receipt.json 解析失败：{e}")),
    }

    // 文档台账块必须与 TSV 生成结果一致
    let expected_block = render_block(&promises, &ledger);
    match extract_doc_block(&docs_text) {
        Some(actual) if actual == expected_block => {}
        Some(_) => errors.push(
            "docs/connection.md 台账块过期：跑 `just proof-status` 重新生成（或对照 TSV 手改）"
                .into(),
        ),
        None => errors.push("docs/connection.md 缺连接台账块标记".into()),
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn rewrite_connection_docs(root: &Path) -> Result<(), String> {
    let promises = parse_promises(
        &fs::read_to_string(root.join("proofs/promises.tsv")).map_err(|e| e.to_string())?,
    )?;
    let ledger = parse_ledger(
        &fs::read_to_string(root.join("proofs/ledger.tsv")).map_err(|e| e.to_string())?,
    )?;
    let docs = fs::read_to_string(root.join("docs/connection.md")).map_err(|e| e.to_string())?;
    let next = replace_doc_block(&docs, &render_block(&promises, &ledger))?;
    fs::write(root.join("docs/connection.md"), next).map_err(|e| e.to_string())?;

    let mut files = serde_json::Map::new();
    for rel in RECEIPT_FILES {
        files.insert(rel.to_string(), sha256_hex_file(root, rel)?.into());
    }
    let receipt = serde_json::json!({
        "policy_version": "1",
        "note": "由 just proof-status 生成；这些源码/规格/台账/对账表改了就必须重签，否则 proof-honesty 判 stale",
        "files": files,
    });
    let text = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())? + "\n";
    fs::write(root.join(RECEIPT_JSON), text).map_err(|e| e.to_string())
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// 最小合法仓库夹具：一 个 PROVED 承诺引用 K1(kani)+L1(lean)+T1(test)。
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_file(
        root,
        "proofs/promises.tsv",
        "id\tlevel\tstatus\tpromise\tevidence\nP1\tkernel\tPROVED\t测试承诺\tK1,L1,T1\n",
    );
    write_file(
        root,
        "proofs/ledger.tsv",
        "id\tkind\tref\tfile\tcount\tstatement\nK1\tkani\tproof_h\tproofs/connection_kani.rs\t-\tKani\nL1\tlean\tspec_thm\tformal/connection/ConnectionSpec.lean\t-\tLean\nT1\ttest\t测试函数\tsrc/device/attach.rs\t-\t测试\n",
    );
    write_file(root, "src/device/attach.rs", "fn 测试函数() {}\n");
    write_file(
        root,
        "proofs/connection_kani.rs",
        "#[kani::proof]\nfn proof_h() {}\n",
    );
    let sha = source_hash(root).unwrap();
    write_file(
        root,
        "proofs/kani_results.tsv",
        &format!(
            "harness\tstatus\tsource_sha\twall_s\tkani_version\nproof_h\tPASS\t{sha}\t1\t0.68.0\n"
        ),
    );
    write_file(
        root,
        "formal/connection/ConnectionSpec.lean",
        "theorem spec_thm : True := by trivial\n",
    );
    write_file(
        root,
        "formal/connection/axioms.txt",
        "'Ferry.Connection.spec_thm' depends on axioms: [propext]\n",
    );
    write_file(root, "formal/connection/parity_table.csv", "h,x\n1,2\n");
    write_file(
        root,
        "formal/connection/Parity.lean",
        "import ConnectionSpec\n",
    );
    write_file(
        root,
        "proofs/expected_kani.json",
        r#"{"version":"1","harnesses":[{"name":"proof_h","expected":"PASS"}]}"#,
    );
    write_file(
        root,
        "proofs/gaps.json",
        r#"{"allowed_core_axioms":["propext"],"gaps":[{"id":"G1","scope":"hardware","statement":"s","mitigation":"m"}]}"#,
    );
    write_file(
        root,
        "docs/connection.md",
        &format!("前言\n{BEGIN_MARK}\n旧\n{END_MARK}\n后记\n"),
    );
    rewrite_connection_docs(root).unwrap();
    tmp
}

fn errors_after(mutate: impl FnOnce(&Path)) -> Vec<String> {
    let tmp = fixture();
    let root = tmp.path();
    mutate(root);
    match check_repo(root) {
        Ok(()) => Vec::new(),
        Err(e) => e,
    }
}

fn expect_red(errors: Vec<String>, needle: &str, case: &str) {
    assert!(
        errors.iter().any(|e| e.contains(needle)),
        "负向样本 `{case}` 应该失败并包含 `{needle}`，实际：{errors:?}"
    );
}

#[test]
fn 证明诚实门禁() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("FERRY_PROOF_WRITE").is_some() {
        rewrite_connection_docs(root).expect("重写 docs/connection.md 台账块失败");
    }
    if let Err(errors) = check_repo(root) {
        panic!("proof-honesty 失败：\n{}", errors.join("\n"));
    }
}

#[test]
fn 证明诚实门禁的负向样本都能红() {
    // 1. 承诺引用不存在的证据
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/promises.tsv",
            "id\tlevel\tstatus\tpromise\tevidence\nP1\tkernel\tPROVED\t测试承诺\tK1,L1,T1,K9\n",
        );
    });
    expect_red(errs, "K9 不存在", "missing evidence");

    // 2. 台账里有孤儿证据
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/ledger.tsv",
            "id\tkind\tref\tfile\tcount\tstatement\nK1\tkani\tproof_h\tproofs/connection_kani.rs\t-\tKani\nL1\tlean\tspec_thm\tformal/connection/ConnectionSpec.lean\t-\tLean\nT1\ttest\t测试函数\tsrc/device/attach.rs\t-\t测试\nT9\ttest\t测试函数\tsrc/device/attach.rs\t-\t孤儿\n",
        );
    });
    expect_red(errs, "孤儿证据 T9", "orphan evidence");

    // 3. PROVED 却没有证明证据
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/promises.tsv",
            "id\tlevel\tstatus\tpromise\tevidence\nP1\tkernel\tPROVED\t测试承诺\tT1\n",
        );
    });
    expect_red(errs, "没有任何 Kani/Lean 证明证据", "PROVED without proof");

    // 4. 证据符号在源码里不存在
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/ledger.tsv",
            "id\tkind\tref\tfile\tcount\tstatement\nK1\tkani\tproof_missing\tproofs/connection_kani.rs\t-\tKani\nL1\tlean\tspec_thm\tformal/connection/ConnectionSpec.lean\t-\tLean\nT1\ttest\t测试函数\tsrc/device/attach.rs\t-\t测试\n",
        );
    });
    expect_red(errs, "找不到 harness", "missing kani symbol");

    // 5. Kani 结果不是 PASS
    let errs = errors_after(|root| {
        let old = fs::read_to_string(root.join("proofs/kani_results.tsv")).unwrap();
        write_file(
            root,
            "proofs/kani_results.tsv",
            &old.replace("PASS", "FAIL"),
        );
    });
    expect_red(errs, "不是 PASS", "kani not PASS");

    // 6. 源码改动导致 Kani 收据过期
    let errs = errors_after(|root| {
        write_file(
            root,
            "src/device/attach.rs",
            "fn 测试函数() { /* changed */ }\n",
        );
    });
    expect_red(errs, "Kani 结果过期", "stale kani receipt");

    // 7. 文档台账块手改 / 过期
    let errs = errors_after(|root| {
        let old = fs::read_to_string(root.join("docs/connection.md")).unwrap();
        write_file(
            root,
            "docs/connection.md",
            &old.replace("测试承诺", "手改过的承诺"),
        );
    });
    expect_red(errs, "台账块过期", "doc block drift");

    // 8. Lean 文件偷偷加 sorry
    let errs = errors_after(|root| {
        write_file(
            root,
            "formal/connection/ConnectionSpec.lean",
            "theorem spec_thm : True := by trivial\ntheorem bad : False := by sorry\n",
        );
    });
    expect_red(errs, "sorry", "lean sorry injected");

    // 9. 未登记的公理
    let errs = errors_after(|root| {
        write_file(
            root,
            "formal/connection/axioms.txt",
            "'Ferry.Connection.spec_thm' depends on axioms: [propext, sorryAx]\n",
        );
    });
    expect_red(errs, "未登记公理", "unknown axiom");

    // 10. gaps 缺字段
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/gaps.json",
            r#"{"allowed_core_axioms":["propext"],"gaps":[{"id":"G1","scope":"hardware"}]}"#,
        );
    });
    expect_red(errs, "statement", "gap missing field");

    // 11. expected_kani 漏登记源码里的 harness
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/expected_kani.json",
            r#"{"version":"1","harnesses":[]}"#,
        );
    });
    expect_red(errs, "有未登记的 harness", "expected kani missing harness");

    // 12. expected_kani 登记了不存在的 harness / 缺结果
    let errs = errors_after(|root| {
        write_file(
            root,
            "proofs/expected_kani.json",
            r#"{"version":"1","harnesses":[{"name":"proof_h","expected":"PASS"},{"name":"proof_ghost","expected":"PASS"}]}"#,
        );
    });
    expect_red(errs, "不存在的 harness", "expected kani ghost");

    // 13. 证明收据过期（Lean 规格被改但没重签）
    let errs = errors_after(|root| {
        write_file(
            root,
            "formal/connection/Parity.lean",
            "import ConnectionSpec\n-- changed without re-sign\n",
        );
    });
    expect_red(errs, "proof-receipt.json 过期", "stale proof receipt");

    // 14. 缺证明收据 = 不通过
    let errs = errors_after(|root| {
        fs::remove_file(root.join("proofs/proof-receipt.json")).unwrap();
    });
    expect_red(errs, "proof-receipt.json", "missing proof receipt");
}

#[test]
fn 夹具本身合法() {
    let tmp = fixture();
    assert!(check_repo(tmp.path()).is_ok());
}
