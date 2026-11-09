use serde_json::{Value, json};

use super::*;

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(object) => object,
        other => panic!("{other} is not an object"),
    }
}

fn valid(tool: ReadTool, args: Value) -> ReadCall {
    tool.validate(&object(args)).unwrap()
}

fn invalid(tool: ReadTool, args: &Value) {
    assert_eq!(
        tool.validate(&object(args.clone())),
        Err(InvalidArguments),
        "{} accepted {args}",
        tool.name()
    );
}

#[test]
fn read_descriptions_match_runtime() {
    assert_eq!(
        ReadTool::ALL.map(ReadTool::name),
        ["grep", "list", "read"],
        "offering order is by name bytes"
    );
    assert!(
        ReadTool::ALL
            .windows(2)
            .all(|pair| pair[0].name() < pair[1].name())
    );
    assert_eq!(
        ReadTool::Read.description(),
        "Read a file or a bounded line range, with its content observation and applicable directory guidance. Read the relevant region before editing. An explicit missing-path result observes that exact path absent; a search with no matches does not. Respect truncation and exclusions."
    );
    assert_eq!(
        ReadTool::List.description(),
        "List entries in the requested directory within the result bound, honoring ignore rules and secret exclusions. Use it to navigate; a filtered or incomplete listing does not prove a path absent."
    );
    assert_eq!(
        ReadTool::Grep.description(),
        "Search repository text within the result bound, honoring ignore rules and secret exclusions. Use narrow paths or patterns, then read surrounding code before editing. No matches in a bounded or filtered search do not prove global absence."
    );
    for tool in ReadTool::ALL {
        let spec = tool.spec();
        assert_eq!(spec.name, tool.name());
        assert_eq!(spec.description, tool.description());
        assert_eq!(spec.parameters, tool.parameters());
        assert_eq!(ReadTool::named(tool.name()), Some(tool));
        assert!(tool.timeout() > Duration::ZERO);
        assert_eq!(spec.parameters["additionalProperties"], json!(false));
    }
    assert_eq!(ReadTool::named("Read"), None);
    assert_eq!(ReadTool::named("read_output"), None);
}

#[test]
fn schema_bounds_are_the_validators_bounds() {
    let read = ReadTool::Read.parameters();
    assert_eq!(read["required"], json!(["path"]));
    assert_eq!(
        read["properties"]["path"]["maxLength"],
        json!(MAX_PATH_CHARS)
    );
    assert_eq!(read["properties"]["limit"]["maximum"], json!(MAX_LINES));
    assert_eq!(read["properties"]["offset"]["maximum"], json!(u32::MAX));
    let grep = ReadTool::Grep.parameters();
    assert_eq!(grep["required"], json!(["pattern"]));
    assert_eq!(
        grep["properties"]["pattern"]["maxLength"],
        json!(MAX_PATTERN_CHARS)
    );
    assert!(ReadTool::List.parameters().get("required").is_none());

    let longest = "é".repeat(MAX_PATH_CHARS);
    let ReadCall::Read(args) = valid(ReadTool::Read, json!({"path": longest})) else {
        panic!("not a read");
    };
    assert_eq!(args.path().chars().count(), MAX_PATH_CHARS);
    invalid(
        ReadTool::Read,
        &json!({"path": "é".repeat(MAX_PATH_CHARS + 1)}),
    );
    valid(
        ReadTool::Grep,
        json!({"pattern": "x".repeat(MAX_PATTERN_CHARS)}),
    );
    invalid(
        ReadTool::Grep,
        &json!({"pattern": "x".repeat(MAX_PATTERN_CHARS + 1)}),
    );
    valid(
        ReadTool::Read,
        json!({"path": "a", "limit": MAX_LINES, "offset": u32::MAX}),
    );
    invalid(
        ReadTool::Read,
        &json!({"path": "a", "limit": MAX_LINES + 1}),
    );
    invalid(
        ReadTool::Read,
        &json!({"path": "a", "offset": u64::from(u32::MAX) + 1}),
    );
}

#[test]
fn defaults_are_the_offered_defaults() {
    let ReadCall::Read(read) = valid(ReadTool::Read, json!({"path": "src/lib.rs"})) else {
        panic!("not a read");
    };
    assert_eq!(
        (read.path(), read.offset(), read.limit()),
        ("src/lib.rs", 1, MAX_LINES)
    );
    let ReadCall::List(list) = valid(ReadTool::List, json!({})) else {
        panic!("not a list");
    };
    assert_eq!(list.path(), ".");
    let ReadCall::Grep(grep) = valid(ReadTool::Grep, json!({"pattern": "fn main"})) else {
        panic!("not a grep");
    };
    assert_eq!(
        (grep.pattern(), grep.path(), grep.ignore_case()),
        ("fn main", ".", false)
    );
    let ReadCall::Grep(grep) = valid(
        ReadTool::Grep,
        json!({"pattern": "x", "path": "src", "ignore_case": true}),
    ) else {
        panic!("not a grep");
    };
    assert_eq!(
        (grep.pattern(), grep.path(), grep.ignore_case()),
        ("x", "src", true)
    );
}

#[test]
fn integral_numbers_are_integers_as_the_schema_says() {
    for limit in [json!(10), json!(10.0), json!(1e1)] {
        let ReadCall::Read(read) = valid(ReadTool::Read, json!({"path": "a", "limit": limit}))
        else {
            panic!("not a read");
        };
        assert_eq!(read.limit(), 10);
    }
    let ReadCall::Read(read) = valid(
        ReadTool::Read,
        json!({"path": "a", "offset": 4_294_967_295.0}),
    ) else {
        panic!("not a read");
    };
    assert_eq!(read.offset(), u32::MAX);
    for offset in [
        json!(0.0),
        json!(-1.0),
        json!(1.5),
        json!(4_294_967_296.0),
        json!(1e300),
    ] {
        invalid(ReadTool::Read, &json!({"path": "a", "offset": offset}));
    }
}

#[test]
fn schema_failures_are_refused_without_coercion() {
    invalid(ReadTool::Read, &json!({}));
    invalid(ReadTool::Read, &json!({"path": ""}));
    invalid(ReadTool::Read, &json!({"path": 7}));
    invalid(ReadTool::Read, &json!({"path": null}));
    invalid(ReadTool::Read, &json!({"path": "a", "extra": 1}));
    invalid(ReadTool::Read, &json!({"path": "a", "offset": 0}));
    invalid(ReadTool::Read, &json!({"path": "a", "offset": -1}));
    invalid(ReadTool::Read, &json!({"path": "a", "limit": 0}));
    invalid(ReadTool::Read, &json!({"path": "a", "limit": 2.5}));
    invalid(ReadTool::Read, &json!({"path": "a", "limit": "10"}));
    invalid(ReadTool::List, &json!({"path": ["a"]}));
    invalid(ReadTool::List, &json!({"recursive": true}));
    invalid(ReadTool::Grep, &json!({"path": "a"}));
    invalid(
        ReadTool::Grep,
        &json!({"pattern": "a", "ignore_case": "yes"}),
    );
    invalid(ReadTool::Grep, &json!({"pattern": "a", "ignore_case": 1}));
}
