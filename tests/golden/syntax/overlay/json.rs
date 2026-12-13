//@ macros: json=serde_json::json
fn f() {
    let v = json!({ "id": id.unwrap(), "tags": [a, null, { "k": true }], key: n + 1, });
    let w = json!(null);
    let x = serde_json::json!([1, x.len(), null]);
    let y = json!({ "a" });
    let z = json!();
    let n = json!({ "outer": { "inner": [[], {}] } });
}
