use std::num::NonZeroUsize;

use serde_json::{Value, json};

use super::command::Shell;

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

/// Asserts `tool` refuses `args`, saying `why`.
fn invalid(tool: ReadTool, args: &Value, why: &str) {
    match tool.validate(&object(args.clone())) {
        Ok(_) => panic!("{} accepted {args}", tool.name()),
        Err(invalid) => assert_eq!(invalid.to_string(), why, "{args}"),
    }
}

#[test]
fn read_descriptions_match_runtime() {
    assert_eq!(
        ReadTool::ALL.map(ReadTool::name),
        ["glob", "grep", "list", "read"],
        "offering order is by name bytes"
    );
    assert!(
        ReadTool::ALL
            .windows(2)
            .all(|pair| pair[0].name() < pair[1].name())
    );
    for tool in ReadTool::ALL {
        let spec = tool.spec();
        assert_eq!(spec.name, tool.name());
        assert_eq!(spec.description, tool.description());
        assert_eq!(spec.parameters, tool.parameters());
        assert_eq!(spec.parameters["additionalProperties"], json!(false));
    }
}

/// The paths in `schema` of properties that carry no description.
fn undescribed(schema: &Value, at: &str) -> Vec<String> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return schema
            .get("items")
            .map(|items| undescribed(items, at))
            .unwrap_or_default();
    };
    properties
        .iter()
        .flat_map(|(name, property)| {
            let here = format!("{at}.{name}");
            let mut missing = undescribed(property, &here);
            if property.get("description").is_none() {
                missing.push(here);
            }
            missing
        })
        .collect()
}

#[test]
fn every_parameter_of_every_built_in_tool_is_described() {
    let at_once = NonZeroUsize::new(3).unwrap();
    let specs = ReadTool::ALL
        .map(ReadTool::spec)
        .into_iter()
        .chain(WriteTool::ALL.map(WriteTool::spec))
        .chain([
            ShellCall::spec(Shell::Bash),
            ShellCall::spec(Shell::Sh),
            TodoArgs::spec(),
            ReadOutputArgs::spec(),
            StopCommandArgs::spec(),
            WebFetchArgs::spec(),
            DelegateArgs::spec("", at_once),
        ]);
    for spec in specs {
        let missing = undescribed(&Value::Object(spec.parameters), &spec.name);
        assert!(missing.is_empty(), "{missing:?}");
    }
}

#[test]
fn delegate_says_how_many_agents_run_at_once() {
    let spec = DelegateArgs::spec("", NonZeroUsize::new(3).unwrap());
    assert!(
        spec.description.contains("up to 3 run at once"),
        "{}",
        spec.description
    );
}

#[test]
fn a_read_tool_stopped_at_its_limit_says_the_limit_and_searches_say_how_to_narrow() {
    assert_eq!(
        ReadTool::ALL.map(ReadTool::timed_out),
        [
            "glob was stopped at its 60-second limit. Narrow the path or the pattern.",
            "grep was stopped at its 60-second limit. Narrow the path or the pattern.",
            "list was stopped at its 30-second limit.",
            "read was stopped at its 30-second limit.",
        ]
    );
}

#[test]
fn every_file_path_says_an_absolute_path_outside_the_workspace_asks() {
    let paths = ReadTool::ALL
        .map(|tool| tool.parameters()["properties"]["path"]["description"].clone())
        .into_iter()
        .chain(
            [WriteTool::Edit, WriteTool::Write]
                .map(|tool| tool.spec().parameters["properties"]["path"]["description"].clone()),
        );
    for description in paths {
        assert!(
            description.as_str().unwrap().contains(
                "relative to the workspace or absolute; one outside the workspace asks the user first"
            ),
            "{description}"
        );
    }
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
        "`path` must be at most 4096 characters",
    );
    valid(
        ReadTool::Grep,
        json!({"pattern": "x".repeat(MAX_PATTERN_CHARS)}),
    );
    invalid(
        ReadTool::Grep,
        &json!({"pattern": "x".repeat(MAX_PATTERN_CHARS + 1)}),
        "`pattern` must be at most 1024 characters",
    );
    valid(
        ReadTool::Read,
        json!({"path": "a", "limit": MAX_LINES, "offset": u32::MAX}),
    );
    invalid(
        ReadTool::Read,
        &json!({"path": "a", "limit": MAX_LINES + 1}),
        "`limit` must be from 1 to 2000",
    );
    invalid(
        ReadTool::Read,
        &json!({"path": "a", "offset": u64::from(u32::MAX) + 1}),
        "`offset` must be from 1 to 4294967295",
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
    let out_of_range = "`offset` must be from 1 to 4294967295";
    for (offset, why) in [
        (json!(0.0), out_of_range),
        (json!(-1.0), out_of_range),
        (json!(1.5), "`offset` must be an integer"),
        (json!(4_294_967_296.0), out_of_range),
        (json!(1e300), out_of_range),
    ] {
        invalid(ReadTool::Read, &json!({"path": "a", "offset": offset}), why);
    }
}

#[test]
fn schema_failures_are_refused_without_coercion() {
    for (tool, args, why) in [
        (ReadTool::Read, json!({}), "`path` is required"),
        (
            ReadTool::Read,
            json!({"path": ""}),
            "`path` must not be empty",
        ),
        (
            ReadTool::Read,
            json!({"path": 7}),
            "`path` must be a string",
        ),
        (
            ReadTool::Read,
            json!({"path": null}),
            "`path` must be a string",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "extra": 1}),
            "`extra` is not an argument this tool takes",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "offset": 0}),
            "`offset` must be from 1 to 4294967295",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "offset": -1}),
            "`offset` must be from 1 to 4294967295",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "limit": 0}),
            "`limit` must be from 1 to 2000",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "limit": 2.5}),
            "`limit` must be an integer",
        ),
        (
            ReadTool::Read,
            json!({"path": "a", "limit": "10"}),
            "`limit` must be an integer",
        ),
        (
            ReadTool::List,
            json!({"path": ["a"]}),
            "`path` must be a string",
        ),
        (
            ReadTool::List,
            json!({"recursive": true}),
            "`recursive` is not an argument this tool takes",
        ),
        (
            ReadTool::Grep,
            json!({"path": "a"}),
            "`pattern` is required",
        ),
        (
            ReadTool::Grep,
            json!({"pattern": "a", "ignore_case": "yes"}),
            "`ignore_case` must be true or false",
        ),
        (
            ReadTool::Grep,
            json!({"pattern": "a", "ignore_case": 1}),
            "`ignore_case` must be true or false",
        ),
    ] {
        invalid(tool, &args, why);
    }
}

fn write_call(tool: WriteTool, args: Value) -> Result<WriteCall, InvalidArguments> {
    tool.validate(&object(args))
}

#[test]
fn edit_messages_match_descriptions() {
    assert_eq!(WriteTool::ALL.map(WriteTool::name), ["edit", "write"]);
    for tool in WriteTool::ALL {
        let spec = tool.spec();
        assert_eq!(
            (spec.name.as_str(), spec.description.as_str()),
            (tool.name(), tool.description())
        );
        assert_eq!(spec.parameters, tool.parameters());
        assert_eq!(spec.parameters["additionalProperties"], json!(false));
    }
    assert_eq!(
        WriteTool::Edit.parameters()["required"],
        json!(["path", "old_string", "new_string"])
    );
    assert_eq!(
        WriteTool::Write.parameters()["required"],
        json!(["path", "content"])
    );
    let edit = WriteTool::Edit.parameters();
    let described = edit["properties"]["old_string"]["description"]
        .as_str()
        .unwrap();
    assert!(described.contains(&MAX_EDIT_STRING_BYTES.to_string()));
    let write = WriteTool::Write.parameters();
    let described = write["properties"]["content"]["description"]
        .as_str()
        .unwrap();
    assert!(described.contains(&MAX_WRITE_CONTENT_BYTES.to_string()));
    assert_eq!(MAX_WRITE_CONTENT_BYTES, crate::provider::MAX_ARGS_BYTES);
}

#[test]
fn edit_arguments_are_bounded_in_bytes_and_unchecked_against_each_other() {
    let Ok(WriteCall::Edit(args)) = write_call(
        WriteTool::Edit,
        json!({"path": "a", "old_string": "", "new_string": ""}),
    ) else {
        panic!("an empty replacement is the schema's to pass");
    };
    assert_eq!(
        (args.path(), args.old_string(), args.new_string()),
        ("a", "", "")
    );
    let at_bound = "é".repeat(MAX_EDIT_STRING_BYTES / 2);
    assert!(
        write_call(
            WriteTool::Edit,
            json!({"path": "a", "old_string": at_bound, "new_string": "x"}),
        )
        .is_ok()
    );
    let over = format!("{at_bound}x");
    let too_long = format!("must be at most {MAX_EDIT_STRING_BYTES} bytes");
    for (args, why) in [
        (
            json!({"path": "a", "old_string": over, "new_string": "x"}),
            format!("`old_string` {too_long}"),
        ),
        (
            json!({"path": "a", "old_string": "x", "new_string": over}),
            format!("`new_string` {too_long}"),
        ),
        (
            json!({"path": "a", "old_string": "x"}),
            "`new_string` is required".to_owned(),
        ),
        (
            json!({"old_string": "x", "new_string": "y"}),
            "`path` is required".to_owned(),
        ),
        (
            json!({"path": "", "old_string": "x", "new_string": "y"}),
            "`path` must not be empty".to_owned(),
        ),
        (
            json!({"path": "a", "old_string": 1, "new_string": "y"}),
            "`old_string` must be a string".to_owned(),
        ),
        (
            json!({"path": "a", "old_string": "x", "new_string": "y", "replace_all": true}),
            "`replace_all` is not an argument this tool takes".to_owned(),
        ),
    ] {
        let refused = write_call(WriteTool::Edit, args.clone()).unwrap_err();
        assert_eq!(refused.to_string(), why, "{args}");
    }
}

#[test]
fn write_content_may_be_empty_and_is_bounded_in_bytes() {
    let Ok(WriteCall::Write(args)) =
        write_call(WriteTool::Write, json!({"path": "a/b", "content": ""}))
    else {
        panic!("an empty file is a valid write");
    };
    assert_eq!((args.path(), args.content()), ("a/b", ""));
    let at_bound = "x".repeat(MAX_WRITE_CONTENT_BYTES);
    let call = write_call(WriteTool::Write, json!({"path": "a", "content": at_bound})).unwrap();
    assert_eq!((call.tool(), call.path()), (WriteTool::Write, "a"));
    for (args, why) in [
        (
            json!({"path": "a", "content": format!("{at_bound}x")}),
            format!("`content` must be at most {MAX_WRITE_CONTENT_BYTES} bytes"),
        ),
        (json!({"path": "a"}), "`content` is required".to_owned()),
        (
            json!({"path": "a", "content": null}),
            "`content` must be a string".to_owned(),
        ),
        (
            json!({"path": "a", "content": "", "mode": "100755"}),
            "`mode` is not an argument this tool takes".to_owned(),
        ),
    ] {
        let refused = write_call(WriteTool::Write, args.clone()).unwrap_err();
        assert_eq!(refused.to_string(), why, "{args}");
    }
}
