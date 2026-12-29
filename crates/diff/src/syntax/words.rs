use super::{Language, SyntaxKind};

pub(super) fn classify(lang: Language, word: &str, previous: &str, after: &str) -> SyntaxKind {
    use Language::*;
    use SyntaxKind::*;
    let folded;
    let name = if matches!(lang, Vhdl | StructuredText | PowerShell) && word.len() < 64 {
        folded = word.to_ascii_lowercase();
        folded.as_str()
    } else {
        word
    };

    if matches!(lang, Toml | Yaml | Json) && after.starts_with(if lang == Toml { '=' } else { ':' })
    {
        return Property;
    }
    if matches!(
        name,
        "false"
            | "true"
            | "null"
            | "nullptr"
            | "NULL"
            | "None"
            | "False"
            | "True"
            | "undefined"
            | "NaN"
            | "nil"
            | "self"
            | "this"
            | "super"
    ) {
        return Constant;
    }
    if matches!(
        lang,
        C | Cpp | CSharp | Java | Rust | JavaScript | TypeScript
    ) && matches!(
        name,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extern"
            | "for"
            | "if"
            | "import"
            | "in"
            | "inline"
            | "new"
            | "private"
            | "protected"
            | "public"
            | "return"
            | "static"
            | "struct"
            | "switch"
            | "throw"
            | "try"
            | "while"
            | "async"
            | "await"
            | "yield"
            | "interface"
            | "finally"
            | "abstract"
            | "extends"
            | "implements"
    ) {
        return Keyword;
    }
    if matches!(lang, C | Cpp | CSharp | Java | Rust | TypeScript)
        && matches!(
            name,
            "bool"
                | "boolean"
                | "char"
                | "double"
                | "float"
                | "int"
                | "long"
                | "short"
                | "signed"
                | "unsigned"
                | "void"
                | "string"
                | "String"
                | "byte"
                | "size_t"
                | "ptrdiff_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "uint"
                | "ushort"
                | "ulong"
                | "decimal"
                | "object"
                | "auto"
        )
    {
        return Type;
    }
    match lang {
        C | Cpp | CSharp | Java => {
            if matches!(lang, C | Cpp) {
                if matches!(
                    name,
                    "__I"
                        | "__O"
                        | "__IO"
                        | "__IM"
                        | "__OM"
                        | "__IOM"
                        | "__STATIC_INLINE"
                        | "__STATIC_FORCEINLINE"
                        | "__weak"
                        | "__irq"
                        | "__interrupt"
                        | "__root"
                        | "__packed"
                        | "__ASM"
                        | "__INLINE"
                ) {
                    return Keyword;
                }
                if name.ends_with("_t") || matches!(name, "__int64" | "__int32") {
                    return Type;
                }
            }
            if matches!(
                name,
                "asm"
                    | "alignas"
                    | "alignof"
                    | "base"
                    | "checked"
                    | "concept"
                    | "constexpr"
                    | "consteval"
                    | "constinit"
                    | "decltype"
                    | "delegate"
                    | "delete"
                    | "dynamic_cast"
                    | "event"
                    | "explicit"
                    | "final"
                    | "fixed"
                    | "friend"
                    | "get"
                    | "goto"
                    | "implicit"
                    | "instanceof"
                    | "internal"
                    | "is"
                    | "lock"
                    | "mutable"
                    | "namespace"
                    | "noexcept"
                    | "operator"
                    | "out"
                    | "override"
                    | "package"
                    | "params"
                    | "partial"
                    | "readonly"
                    | "record"
                    | "ref"
                    | "register"
                    | "reinterpret_cast"
                    | "requires"
                    | "restrict"
                    | "sealed"
                    | "set"
                    | "sizeof"
                    | "static_cast"
                    | "synchronized"
                    | "template"
                    | "throws"
                    | "typedef"
                    | "typename"
                    | "union"
                    | "using"
                    | "var"
                    | "virtual"
                    | "volatile"
                    | "where"
                    | "unsafe"
                    | "__attribute__"
                    | "__declspec"
                    | "__inline"
            ) {
                return Keyword;
            }
        }
        Rust => {
            if matches!(
                name,
                "as" | "crate"
                    | "dyn"
                    | "fn"
                    | "impl"
                    | "let"
                    | "loop"
                    | "match"
                    | "mod"
                    | "move"
                    | "mut"
                    | "pub"
                    | "ref"
                    | "trait"
                    | "type"
                    | "union"
                    | "unsafe"
                    | "use"
                    | "where"
                    | "macro_rules"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "u8" | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "str"
                    | "Self"
                    | "Option"
                    | "Result"
                    | "Vec"
                    | "Box"
                    | "Arc"
                    | "Rc"
                    | "Some"
                    | "Ok"
                    | "Err"
            ) {
                return Type;
            }
        }
        JavaScript | TypeScript => {
            if matches!(
                name,
                "as" | "debugger"
                    | "delete"
                    | "from"
                    | "function"
                    | "get"
                    | "instanceof"
                    | "let"
                    | "of"
                    | "set"
                    | "typeof"
                    | "var"
                    | "void"
                    | "with"
                    | "type"
                    | "namespace"
                    | "keyof"
                    | "readonly"
                    | "declare"
                    | "satisfies"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "number"
                    | "any"
                    | "unknown"
                    | "never"
                    | "bigint"
                    | "symbol"
                    | "Array"
                    | "Promise"
                    | "Map"
                    | "Set"
            ) {
                return Type;
            }
            if after.starts_with(':') {
                return Property;
            }
        }
        Python => {
            if matches!(
                name,
                "and"
                    | "as"
                    | "assert"
                    | "async"
                    | "await"
                    | "break"
                    | "class"
                    | "continue"
                    | "def"
                    | "del"
                    | "elif"
                    | "else"
                    | "except"
                    | "finally"
                    | "for"
                    | "from"
                    | "global"
                    | "if"
                    | "import"
                    | "in"
                    | "is"
                    | "lambda"
                    | "nonlocal"
                    | "not"
                    | "or"
                    | "pass"
                    | "raise"
                    | "return"
                    | "try"
                    | "while"
                    | "with"
                    | "yield"
                    | "match"
                    | "case"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "int"
                    | "float"
                    | "str"
                    | "bool"
                    | "list"
                    | "set"
                    | "tuple"
                    | "dict"
                    | "bytes"
                    | "object"
                    | "type"
            ) {
                return Type;
            }
        }
        Verilog | SystemVerilog => {
            if matches!(
                name,
                "always"
                    | "always_comb"
                    | "always_ff"
                    | "always_latch"
                    | "assign"
                    | "automatic"
                    | "begin"
                    | "case"
                    | "casex"
                    | "casez"
                    | "class"
                    | "clocking"
                    | "default"
                    | "disable"
                    | "do"
                    | "else"
                    | "end"
                    | "endcase"
                    | "endclass"
                    | "endfunction"
                    | "endgenerate"
                    | "endinterface"
                    | "endmodule"
                    | "endpackage"
                    | "endtask"
                    | "enum"
                    | "for"
                    | "foreach"
                    | "forever"
                    | "fork"
                    | "function"
                    | "generate"
                    | "if"
                    | "import"
                    | "initial"
                    | "inout"
                    | "input"
                    | "interface"
                    | "join"
                    | "localparam"
                    | "modport"
                    | "module"
                    | "negedge"
                    | "or"
                    | "output"
                    | "package"
                    | "parameter"
                    | "posedge"
                    | "property"
                    | "repeat"
                    | "return"
                    | "signed"
                    | "struct"
                    | "task"
                    | "typedef"
                    | "unique"
                    | "unsigned"
                    | "wait"
                    | "while"
                    | "assert"
                    | "assume"
                    | "cover"
                    | "endproperty"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "bit"
                    | "byte"
                    | "int"
                    | "integer"
                    | "logic"
                    | "longint"
                    | "real"
                    | "reg"
                    | "shortint"
                    | "string"
                    | "time"
                    | "tri"
                    | "wire"
                    | "genvar"
                    | "supply0"
                    | "supply1"
            ) {
                return Type;
            }
            if name.starts_with('$') {
                return Function;
            }
        }
        Vhdl => {
            if matches!(
                name,
                "abs"
                    | "access"
                    | "after"
                    | "alias"
                    | "all"
                    | "and"
                    | "architecture"
                    | "array"
                    | "assert"
                    | "attribute"
                    | "begin"
                    | "block"
                    | "body"
                    | "buffer"
                    | "bus"
                    | "case"
                    | "component"
                    | "configuration"
                    | "constant"
                    | "downto"
                    | "else"
                    | "elsif"
                    | "end"
                    | "entity"
                    | "exit"
                    | "file"
                    | "for"
                    | "function"
                    | "generate"
                    | "generic"
                    | "if"
                    | "in"
                    | "inout"
                    | "is"
                    | "library"
                    | "loop"
                    | "map"
                    | "mod"
                    | "nand"
                    | "next"
                    | "nor"
                    | "not"
                    | "of"
                    | "on"
                    | "open"
                    | "or"
                    | "others"
                    | "out"
                    | "package"
                    | "port"
                    | "procedure"
                    | "process"
                    | "range"
                    | "record"
                    | "register"
                    | "rem"
                    | "report"
                    | "return"
                    | "select"
                    | "severity"
                    | "signal"
                    | "subtype"
                    | "then"
                    | "to"
                    | "type"
                    | "until"
                    | "use"
                    | "variable"
                    | "wait"
                    | "when"
                    | "while"
                    | "with"
                    | "xor"
                    | "xnor"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "bit"
                    | "bit_vector"
                    | "boolean"
                    | "integer"
                    | "natural"
                    | "positive"
                    | "real"
                    | "signed"
                    | "std_logic"
                    | "std_logic_vector"
                    | "std_ulogic"
                    | "std_ulogic_vector"
                    | "string"
                    | "time"
                    | "unsigned"
            ) {
                return Type;
            }
        }
        StructuredText => {
            if matches!(
                name,
                "action"
                    | "abstract"
                    | "attribute"
                    | "by_ref"
                    | "end_interface"
                    | "end_property"
                    | "end_union"
                    | "end_transition"
                    | "final"
                    | "internal"
                    | "override"
                    | "private"
                    | "public"
                    | "protected"
                    | "union"
                    | "var_inst"
                    | "var_stat"
                    | "var_access"
                    | "and"
                    | "and_then"
                    | "array"
                    | "at"
                    | "by"
                    | "case"
                    | "constant"
                    | "continue"
                    | "do"
                    | "else"
                    | "elsif"
                    | "end_action"
                    | "end_case"
                    | "end_for"
                    | "end_function"
                    | "end_function_block"
                    | "end_if"
                    | "end_method"
                    | "end_program"
                    | "end_repeat"
                    | "end_struct"
                    | "end_type"
                    | "end_var"
                    | "end_while"
                    | "exit"
                    | "extends"
                    | "for"
                    | "function"
                    | "function_block"
                    | "if"
                    | "implements"
                    | "interface"
                    | "method"
                    | "mod"
                    | "not"
                    | "of"
                    | "or"
                    | "or_else"
                    | "persistent"
                    | "pointer"
                    | "program"
                    | "property"
                    | "reference"
                    | "repeat"
                    | "retain"
                    | "return"
                    | "struct"
                    | "then"
                    | "to"
                    | "type"
                    | "until"
                    | "var"
                    | "var_config"
                    | "var_external"
                    | "var_global"
                    | "var_in_out"
                    | "var_input"
                    | "var_output"
                    | "var_temp"
                    | "while"
                    | "with"
                    | "xor"
            ) {
                return Keyword;
            }
            if matches!(
                name,
                "bool"
                    | "byte"
                    | "date"
                    | "date_and_time"
                    | "dint"
                    | "dt"
                    | "dword"
                    | "int"
                    | "lint"
                    | "lreal"
                    | "ltime"
                    | "lword"
                    | "real"
                    | "sint"
                    | "string"
                    | "time"
                    | "time_of_day"
                    | "tod"
                    | "udint"
                    | "uint"
                    | "ulint"
                    | "usint"
                    | "word"
                    | "wstring"
                    | "ton"
                    | "tof"
                    | "tp"
                    | "r_trig"
                    | "f_trig"
                    | "ltod"
                    | "ldate"
                    | "ldt"
                    | "l_date_and_time"
                    | "wchar"
                    | "ctu"
                    | "ctd"
                    | "ctud"
                    | "ton_time"
                    | "tof_time"
            ) {
                return Type;
            }
        }
        Shell | PowerShell => {
            if lang == PowerShell {
                if name.contains('-') {
                    return Function;
                }
                if matches!(
                    name,
                    "begin"
                        | "process"
                        | "end"
                        | "elseif"
                        | "switch"
                        | "filter"
                        | "class"
                        | "finally"
                        | "param"
                        | "break"
                        | "continue"
                        | "trap"
                        | "using"
                        | "foreach"
                        | "in"
                        | "do"
                        | "until"
                ) {
                    return Keyword;
                }
                if matches!(
                    name,
                    "string"
                        | "int"
                        | "long"
                        | "int32"
                        | "int64"
                        | "byte"
                        | "uint32"
                        | "uint64"
                        | "bool"
                        | "pscustomobject"
                        | "hashtable"
                        | "datetime"
                        | "array"
                        | "object"
                ) {
                    return Type;
                }
            }
            if matches!(
                name,
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "case"
                    | "esac"
                    | "for"
                    | "foreach"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "function"
                    | "local"
                    | "export"
                    | "return"
                    | "exit"
                    | "param"
                    | "try"
                    | "catch"
                    | "throw"
            ) {
                return Keyword;
            }
            if name.starts_with('$') {
                return Property;
            }
        }
        _ => {}
    }
    if matches!(
        previous,
        "class" | "struct" | "enum" | "type" | "trait" | "interface" | "module" | "entity" | "impl"
    ) {
        Type
    } else if after.starts_with('(') || matches!(previous, "fn" | "def" | "function") {
        Function
    } else if previous == "." || previous == "->" {
        Property
    } else if word.len() > 1
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && !word.bytes().any(|b| b.is_ascii_lowercase())
    {
        Constant
    } else if matches!(lang, Rust | CSharp | Java | TypeScript)
        && word.as_bytes()[0].is_ascii_uppercase()
    {
        Type
    } else {
        PlainText
    }
}
