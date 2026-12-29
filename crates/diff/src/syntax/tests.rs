use super::*;
use SyntaxKind::*;

fn document(lines: &[&str]) -> DiffDocument {
    let mut patch = format!("@@ -0,0 +1,{} @@\n", lines.len());
    for line in lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    DiffDocument::parse(patch.into_bytes())
}

fn fragments<'a>(
    doc: &'a DiffDocument,
    syntax: &SyntaxIndex,
    index: usize,
    side: Side,
) -> Vec<(&'a str, SyntaxKind)> {
    let text = std::str::from_utf8(doc.display_bytes(index).unwrap()).unwrap();
    syntax
        .tokens(index, doc.kind(index).unwrap(), side, text, 0..text.len())
        .into_iter()
        .map(|token| (&text[token.range], token.kind))
        .collect()
}

fn check(path: &str, text: &str, expected: &[(&str, SyntaxKind)]) {
    let doc = document(&[text]);
    let lang = Language::for_path(Path::new(path));
    let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, lang, || false).unwrap();
    let actual = fragments(&doc, &syntax, 1, Side::Right);
    for item in expected {
        assert!(
            actual.contains(item),
            "{path} expected {item:?} in {actual:?}"
        );
    }
}

#[test]
fn embedded_and_plc_syntax() {
    check(
        "driver.h",
        "#include <stdint.h>",
        &[("#include", Directive), ("<stdint.h>", String)],
    );
    check(
        "reg.cpp",
        "uint32_t value = io->read(0xFFu); // 寄存器",
        &[
            ("uint32_t", Type),
            ("read", Function),
            ("0xFFu", Number),
            ("// 寄存器", Comment),
        ],
    );
    check(
        "pulse.sv",
        "always_ff @(posedge clk) count <= 16'h00FA;",
        &[
            ("always_ff", Keyword),
            ("posedge", Keyword),
            ("<=", Operator),
            ("16'h00FA", Number),
        ],
    );
    check(
        "io.v",
        "`define READY 1'b1",
        &[
            ("`define", Directive),
            ("READY", Constant),
            ("1'b1", Number),
        ],
    );
    check(
        "bus.VHDL",
        "SIGNAL q : std_logic := '1'; -- 上升沿",
        &[
            ("SIGNAL", Keyword),
            ("std_logic", Type),
            ("'1'", String),
            ("-- 上升沿", Comment),
        ],
    );
    check(
        "io.vhd",
        "if clk'event and clk='1' then",
        &[("if", Keyword), ("and", Keyword), ("then", Keyword)],
    );
    check(
        "校准.ST",
        "VAR_INPUT ready AT %IX1.0 : BOOL; (* 中文 *) END_VAR",
        &[
            ("VAR_INPUT", Keyword),
            ("AT", Keyword),
            ("%IX1.0", Constant),
            ("BOOL", Type),
            ("(* 中文 *)", Comment),
            ("END_VAR", Keyword),
        ],
    );
    check(
        "test.iecst",
        "timer(IN := value, PT := T#10ms); mask := 16#FF;",
        &[("timer", Function), ("T#10ms", Number), ("16#FF", Number)],
    );
}

#[test]
fn strings_numbers_comments_and_declarations() {
    check(
        "a.rs",
        r##"pub fn parse<'a>(s: &'a str) { println!(r#"// 你好"#); }"##,
        &[
            ("pub", Keyword),
            ("parse", Function),
            ("str", Type),
            ("println", Directive),
            ("r#\"// 你好\"#", String),
        ],
    );
    check(
        "a.py",
        "def run(x: float = 1.2e-3): # 变更",
        &[
            ("def", Keyword),
            ("run", Function),
            ("float", Type),
            ("1.2e-3", Number),
            ("# 变更", Comment),
        ],
    );
    check(
        "a.js",
        "const obj = { code: 42, label: \"test\\n\" }",
        &[
            ("const", Keyword),
            ("code", Property),
            ("42", Number),
            ("\\n", Escape),
        ],
    );
    check(
        "a.json",
        r#"{"key": "\u1234", "value": true}"#,
        &[
            ("\"key\"", Property),
            ("\\u1234", Escape),
            ("true", Constant),
        ],
    );
    check(
        "readme.MD",
        "**标题** [详细](doc.md) `x`",
        &[
            ("**标题**", Emphasis),
            ("[详细](doc.md)", Link),
            ("`x`", Code),
        ],
    );
    check(
        "name.toml",
        "limit = 0x10 # default",
        &[
            ("limit", Property),
            ("0x10", Number),
            ("# default", Comment),
        ],
    );
    check(
        "s.ps1",
        "if ($value) { # note",
        &[("if", Keyword), ("$value", Property), ("# note", Comment)],
    );
}

#[test]
fn left_and_right_continuations_diverge_and_reset_at_a_gap() {
    let doc = DiffDocument::parse(
        b"@@ -1,2 +1,2 @@\n-/* old\n+int start;\n int same;\n@@ -10 +10 @@\n int other;\n".to_vec(),
    );
    let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::C, || false).unwrap();
    assert_eq!(
        fragments(&doc, &syntax, 3, Side::Left),
        vec![("int same;", Comment)]
    );
    assert!(fragments(&doc, &syntax, 3, Side::Right).contains(&("int", Type)));
    assert!(fragments(&doc, &syntax, 5, Side::Left).contains(&("int", Type)));
    assert!(fragments(&doc, &syntax, 0, Side::Left).is_empty());
}

#[test]
fn multiline_fences_triples_and_nested_block_comments() {
    let md = document(&["# 标题", "```rust", "let x = true;", "```", "let x = true;"]);
    let syntax = SyntaxIndex::build(&md, DiffEncoding::Utf8, Language::Markdown, || false).unwrap();
    assert_eq!(
        fragments(&md, &syntax, 1, Side::Right),
        vec![("# 标题", Heading)]
    );
    assert!(fragments(&md, &syntax, 3, Side::Right).contains(&("let", Keyword)));
    assert!(fragments(&md, &syntax, 5, Side::Right).is_empty());
    for (lang, lines, expected) in [
        (
            Language::Rust,
            ["/* outer /* inner", " */ x", "*/ let x = 1;"],
            Comment,
        ),
        (
            Language::Python,
            ["'''start", "  # not a comment", "''' + 1"],
            String,
        ),
        (
            Language::JavaScript,
            ["const a = `start", "  // not a comment", "` + 1"],
            String,
        ),
        (
            Language::StructuredText,
            ["(* one (* two", " *) IF", "*) x := 1;"],
            Comment,
        ),
    ] {
        let doc = document(&lines);
        let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, lang, || false).unwrap();
        assert_eq!(
            fragments(&doc, &syntax, 2, Side::Right),
            vec![(lines[1], expected)]
        );
        assert!(fragments(&doc, &syntax, 3, Side::Right).contains(&("1", Number)));
    }
}

#[test]
fn clipped_tokens_are_valid_and_long_line_anchors_preserve_state() {
    let text = format!(
        "{}let x = \"{}\"; /*{}*/ call(12);",
        "value += 1; ".repeat(5_000),
        "中".repeat(4_000),
        "🦀".repeat(4_000)
    );
    let doc = document(&[&text]);
    let colors = SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::Rust, || false).unwrap();
    assert!(colors.long.len() < 64);
    for (needle, kind) in [
        ("🦀", Comment),
        ("中", String),
        ("12", Number),
        ("call", Function),
    ] {
        let pos = text.rfind(needle).unwrap();
        let range = pos..pos + needle.len();
        assert_eq!(
            colors.tokens(1, LineKind::Addition, Side::Right, &text, range.clone()),
            vec![SyntaxToken { range, kind }]
        );
    }
    assert!(SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::Rust, || true).is_none());
}

#[test]
fn arbitrary_utf8_tokens_do_not_overlap_or_split_scalars() {
    let parts = [
        "👩‍💻",
        "α",
        "变",
        "\\",
        "'",
        "'1'",
        "/*",
        "(*",
        "*/",
        "*)",
        "0x10",
        "/",
        "---",
        "###",
        "r##\"",
        "\"##",
        "`",
        " ",
        "!",
        "VHDL",
        "\"",
        "*",
        "()",
        "/*/**/",
        "#[A]",
        "<<",
        "?",
    ];
    let mut seed = 87usize;
    let mut lines = Vec::new();
    for _ in 0..200 {
        let mut s = std::string::String::new();
        for _ in 0..64 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            s.push_str(parts[(seed >> 8) % parts.len()]);
        }
        lines.push(s);
    }
    let doc = document(&lines.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    for name in [
        "cpp", "rs", "py", "js", "ts", "sv", "vhdl", "st", "json", "md", "sh", "cs", "toml", "txt",
        "xml", "ps1",
    ] {
        let language = Language::from_name(name);
        let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, language, || false).unwrap();
        for (n, line) in lines.iter().enumerate() {
            let mut last = 0;
            for token in syntax.tokens(
                n + 1,
                LineKind::Addition,
                Side::Unified,
                line,
                0..line.len(),
            ) {
                assert!(token.range.start >= last);
                assert!(!line.get(token.range.clone()).unwrap().is_empty());
                last = token.range.end;
            }
        }
    }
}

#[test]
fn synthetic_controller_firmware_build_and_hdl_samples() {
    check(
        "adc.c",
        "__IO uint32_t *reg = (uint32_t *)0x40010000UL;",
        &[
            ("__IO", Keyword),
            ("uint32_t", Type),
            ("0x40010000UL", Number),
        ],
    );
    assert_eq!(Language::for_path(Path::new("board.H")), Language::Cpp);
    check(
        "board.h",
        "__STATIC_INLINE sample_t ADC_Convert(uint_fast16_t raw);",
        &[
            ("__STATIC_INLINE", Keyword),
            ("sample_t", Type),
            ("ADC_Convert", Function),
            ("uint_fast16_t", Type),
        ],
    );
    check(
        "output.st",
        "{attribute 'qualified_only'} VAR_STAT Flag AT %I* : WORD := WORD#16#FFFF-1;",
        &[
            ("{attribute 'qualified_only'}", Directive),
            ("VAR_STAT", Keyword),
            ("%I*", Constant),
            ("WORD", Type),
            ("WORD#16#FFFF", Number),
            ("-", Operator),
            ("1", Number),
        ],
    );
    check(
        "timing.st",
        "start := DT#2026-12-26-08:00:00; timer(PT:=T#-20ms);",
        &[("DT#2026-12-26-08:00:00", Number), ("T#-20ms", Number)],
    );
    check(
        "register.v",
        "always @(*) if (valid) code <= 8'b01??_11xz;",
        &[
            ("always", Keyword),
            ("if", Keyword),
            ("<=", Operator),
            ("8'b01??_11xz", Number),
        ],
    );
    check(
        "release.ps1",
        r#"Get-Content -LiteralPath $env:SDK | Where-Object { $_ -match 'C:\工程' }"#,
        &[
            ("Get-Content", Function),
            ("-LiteralPath", Property),
            ("$env:SDK", Property),
            ("Where-Object", Function),
            ("$_", Property),
            ("-match", Operator),
            (r#"'C:\工程'"#, String),
        ],
    );
    for (path, lines, inside, tail) in [
        (
            "pulse.v",
            ["(* keep =", "\"true\", preserve = 1", "*) wire clk;"],
            Directive,
            ("wire", Type),
        ),
        (
            "deploy.ps1",
            ["<# example", "Get-Content $env:SDK", "#> IF ($true) {"],
            Comment,
            ("IF", Keyword),
        ),
        (
            "build.ps1",
            ["$body = @\"", "# data", "\"@; exit"],
            String,
            ("exit", Keyword),
        ),
    ] {
        let doc = document(&lines);
        let syntax = SyntaxIndex::build(
            &doc,
            DiffEncoding::Utf8,
            Language::for_path(Path::new(path)),
            || false,
        )
        .unwrap();
        assert_eq!(
            fragments(&doc, &syntax, 2, Side::Right),
            [(lines[1], inside)]
        );
        assert!(fragments(&doc, &syntax, 3, Side::Right).contains(&tail));
    }
}

#[test]
fn xml_continuations_are_side_aware_and_entities_are_only_tokens() {
    for file in [
        "board.ewp",
        "layout.axaml",
        "schema.xsd",
        "module.xml",
        "boot.manifest",
        "page.resx",
    ] {
        check(
            file,
            r#"<xm:Channel id="1" mode='±10V'>输入 &amp; 输出</xm:Channel>"#,
            &[
                ("xm:Channel", Type),
                ("id", Property),
                ("\"1\"", String),
                ("mode", Property),
                ("'±10V'", String),
                ("&amp;", Escape),
            ],
        );
    }
    let raw = "@@ -1,3 +1,3 @@\n-<!-- old\n+<Pin\n value='中文'\n--->\n+/>\n";
    let doc = DiffDocument::parse(raw.as_bytes().to_vec());
    let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::Xml, || false).unwrap();
    assert!(fragments(&doc, &syntax, 3, Side::Left).contains(&("value='中文'", Comment)));
    assert!(fragments(&doc, &syntax, 3, Side::Right).contains(&("value", Property)));
    let doc = document(&["<Text><![CDATA[", "<xml>&amp;</xml>", "]]></Text>"]);
    let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::Xml, || false).unwrap();
    assert_eq!(
        fragments(&doc, &syntax, 2, Side::Right),
        [("<xml>&amp;</xml>", Code)]
    );
    assert!(fragments(&doc, &syntax, 3, Side::Right).contains(&("Text", Type)));
}

#[test]
fn sparse_xml_anchor_preserves_in_tag_state_when_scrolling_to_late_attributes() {
    let text = format!("<module {} final=\"目标\"/>", "id=\"中文\" ".repeat(2000));
    let doc = document(&[&text]);
    let syntax = SyntaxIndex::build(&doc, DiffEncoding::Utf8, Language::Xml, || false).unwrap();
    let start = text.find("final=").unwrap();
    let spans = syntax.tokens(1, LineKind::Addition, Side::Right, &text, start..text.len());
    assert!(
        spans
            .iter()
            .any(|t| t.kind == Property && &text[t.range.clone()] == "final")
    );
    assert!(
        spans
            .iter()
            .any(|t| t.kind == String && &text[t.range.clone()] == "\"目标\"")
    );
    assert!(syntax.long.len() < 20);
}
