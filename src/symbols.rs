//! tree-sitter symbol extraction (C, C++, PHP, JS, TS/TSX, Python). Other languages: text only.
use tree_sitter::{Language, Node, Parser};

#[derive(Debug, Clone, serde::Serialize)]
pub struct Sym {
    pub kind: String,
    pub name: String,
    pub qualname: String,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub body_hash: String,
}

pub fn language(lang: &str) -> Option<Language> {
    Some(match lang {
        "c" => tree_sitter_c::LANGUAGE.into(),
        "cpp" => tree_sitter_cpp::LANGUAGE.into(),
        "php" => tree_sitter_php::LANGUAGE_PHP.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        _ => return None,
    })
}

pub fn supported(lang: &str) -> bool {
    matches!(lang, "c" | "cpp" | "php" | "javascript" | "typescript" | "tsx" | "python")
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn decl_name(n: Node, src: &[u8]) -> Option<String> {
    // C/C++ declarators nest: function_declarator -> declarator -> identifier / qualified_identifier ...
    let mut cur = n;
    for _ in 0..12 {
        match cur.kind() {
            "identifier" | "field_identifier" | "qualified_identifier" | "destructor_name" | "operator_name" | "type_identifier" | "name"
            | "property_identifier" | "private_property_identifier" => return Some(text(cur, src).to_string()),
            _ => {}
        }
        if let Some(d) = cur.child_by_field_name("declarator").or_else(|| cur.child_by_field_name("name")) {
            cur = d;
        } else {
            // first named child that looks like a name
            let mut w = cur.walk();
            let next = cur.named_children(&mut w).find(|c| c.kind().contains("declarator") || c.kind().contains("identifier"));
            match next {
                Some(c) => cur = c,
                None => return None,
            }
        }
    }
    None
}

fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn classify(lang: &str, n: Node) -> Option<&'static str> {
    let k = n.kind();
    let c_like = matches!(lang, "c" | "cpp");
    Some(match k {
        "function_definition" if c_like => "function",
        "function_definition" if lang == "php" => "function",
        "function_definition" if lang == "python" => "function",
        "class_definition" if lang == "python" => "class",
        "struct_specifier" | "union_specifier" | "enum_specifier" if c_like && n.child_by_field_name("body").is_some() => "type",
        "class_specifier" if lang == "cpp" && n.child_by_field_name("body").is_some() => "class",
        "namespace_definition" => "namespace",
        "class_declaration" | "abstract_class_declaration" => "class",
        "interface_declaration" => "interface",
        "trait_declaration" => "trait",
        "enum_declaration" => "enum",
        "type_alias_declaration" => "type",
        "method_declaration" => "method",
        "method_definition" => "method",
        "function_declaration" | "generator_function_declaration" => "function",
        _ => return None,
    })
}

pub fn extract(lang: &str, src: &[u8]) -> Vec<Sym> {
    let Some(language) = language(lang) else { return vec![] };
    let mut p = Parser::new();
    if p.set_language(&language).is_err() {
        return vec![];
    }
    let Some(tree) = p.parse(src, None) else { return vec![] };
    let sep = if matches!(lang, "c" | "cpp") { "::" } else if lang == "php" { "\\" } else { "." };
    let mut out = vec![];
    let mut scope: Vec<String> = vec![];
    walk(lang, tree.root_node(), src, &mut scope, sep, &mut out, 0);
    out
}

fn walk(lang: &str, n: Node, src: &[u8], scope: &mut Vec<String>, sep: &str, out: &mut Vec<Sym>, depth: usize) {
    if depth > 200 {
        return;
    }
    let mut kind = classify(lang, n);
    let mut name: Option<String> = None;
    let mut body = n.child_by_field_name("body");
    if kind.is_some() {
        name = n.child_by_field_name("name").map(|x| text(x, src).to_string()).or_else(|| decl_name(n, src));
        if matches!(lang, "c" | "cpp") && kind == Some("function") {
            name = n.child_by_field_name("declarator").and_then(|d| decl_name(d, src));
        }
        if kind == Some("function") && !scope.is_empty() && matches!(lang, "python" | "php") {
            // python def inside class = method
            kind = Some("method");
        }
    } else if matches!(n.kind(), "lexical_declaration" | "variable_declaration") && matches!(lang, "javascript" | "typescript" | "tsx") {
        // const foo = () => {} / function() {}
        let mut w = n.walk();
        for d in n.named_children(&mut w) {
            if d.kind() == "variable_declarator" {
                if let (Some(nm), Some(v)) = (d.child_by_field_name("name"), d.child_by_field_name("value")) {
                    if matches!(v.kind(), "arrow_function" | "function_expression" | "function") {
                        push(out, scope, sep, "function", text(nm, src).to_string(), n, v.child_by_field_name("body"), src);
                    }
                }
            }
        }
    }
    if let (Some(k), Some(nm)) = (kind, name.clone()) {
        if k == "namespace" {
            // namespaces only extend scope
        } else {
            push(out, scope, sep, k, nm.clone(), n, body.take(), src);
        }
        scope.push(nm);
        let mut w = n.walk();
        for c in n.children(&mut w) {
            walk(lang, c, src, scope, sep, out, depth + 1);
        }
        scope.pop();
        return;
    }
    let mut w = n.walk();
    for c in n.children(&mut w) {
        walk(lang, c, src, scope, sep, out, depth + 1);
    }
}

#[allow(clippy::too_many_arguments)]
fn push(out: &mut Vec<Sym>, scope: &[String], sep: &str, kind: &str, name: String, n: Node, body: Option<Node>, src: &[u8]) {
    let sig_end = body.map(|b| b.start_byte()).unwrap_or_else(|| {
        let s = &src[n.start_byte()..n.end_byte()];
        n.start_byte() + s.iter().position(|&c| c == b'\n').unwrap_or(s.len())
    });
    let signature = crate::util::trunc(&norm_ws(std::str::from_utf8(&src[n.start_byte()..sig_end.max(n.start_byte())]).unwrap_or("")), 240);
    let body_txt = body.map(|b| text(b, src)).unwrap_or_else(|| text(n, src));
    let mut qual = scope.join(sep);
    if !qual.is_empty() {
        qual.push_str(sep);
    }
    qual.push_str(&name);
    out.push(Sym {
        kind: kind.into(),
        name: name.rsplit([':', '.', '\\']).next().unwrap_or(&name).to_string(),
        qualname: qual,
        signature,
        start_line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
        start_byte: n.start_byte(),
        end_byte: n.end_byte(),
        body_hash: crate::util::sha256_hex(norm_ws(body_txt).as_bytes())[..16].to_string(),
    });
}

/// Syntactic references: identifier nodes whose text equals `name` (no semantic resolution).
pub fn references(lang: &str, src: &[u8], name: &str) -> Vec<usize> {
    let Some(language) = language(lang) else { return vec![] };
    let mut p = Parser::new();
    if p.set_language(&language).is_err() {
        return vec![];
    }
    let Some(tree) = p.parse(src, None) else { return vec![] };
    let mut lines = vec![];
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.kind().ends_with("identifier") || n.kind() == "name" {
            if text(n, src) == name {
                lines.push(n.start_position().row + 1);
            }
        }
        let mut w = n.walk();
        for c in n.children(&mut w) {
            stack.push(c);
        }
    }
    lines.sort();
    lines.dedup();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn c_and_py_and_ts() {
        let c = b"int add(int a, int b) { return a+b; }\nstruct P { int x; };\n";
        let s = extract("c", c);
        assert!(s.iter().any(|x| x.name == "add" && x.kind == "function" && x.signature.starts_with("int add")));
        let py = b"class A:\n    def retry(self, n):\n        return n\n\ndef top():\n    pass\n";
        let s = extract("python", py);
        assert!(s.iter().any(|x| x.qualname == "A.retry" && x.kind == "method"));
        assert!(s.iter().any(|x| x.qualname == "top"));
        let ts = b"export class Q { send(x: number): void { } }\nconst replay = async (n) => { return n };\ninterface I { a: string }\n";
        let s = extract("typescript", ts);
        assert!(s.iter().any(|x| x.qualname == "Q.send"));
        assert!(s.iter().any(|x| x.name == "replay"));
        assert!(s.iter().any(|x| x.name == "I" && x.kind == "interface"));
        let cpp = b"namespace net { class Client { public: void resend(int n) { } }; }\nvoid net::Client::other() {}\n";
        let s = extract("cpp", cpp);
        assert!(s.iter().any(|x| x.qualname == "net::Client"), "{s:?}");
        assert!(s.iter().any(|x| x.name == "resend"), "{s:?}");
        let php = b"<?php\nnamespace App;\nclass Up { public function retryUpload($n) { return 1; } }\nfunction helper() {}\n";
        let s = extract("php", php);
        assert!(s.iter().any(|x| x.name == "retryUpload" && x.kind == "method"), "{s:?}");
    }
}
