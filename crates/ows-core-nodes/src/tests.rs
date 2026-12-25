//! Each node with filled-in settings, against results worked out by hand or published ones.

use super::*;
use crate::open_session;
use serde_json::json;

struct FeedHost(&'static str);

impl Host for FeedHost {
    fn http_get(&self, _url: String) -> HostFuture<'_, Result<String, String>> {
        Box::pin(async move { Ok(self.0.to_owned()) })
    }

    fn ask(&self, question: Question) -> HostFuture<'_, Result<Map<String, Value>, String>> {
        Box::pin(async move {
            Ok(question
                .fields
                .into_iter()
                .map(|field| (field.name, json!("yes")))
                .collect())
        })
    }
}

fn call_in(session: &Session, name: &str, with: Value, input: Value) -> Result<Value, String> {
    futures_executor::block_on(run(name, &with, &input, session, &FeedHost("")))
}

fn call(name: &str, with: Value, input: Value) -> Value {
    call_in(&open_session(), name, with, input).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn fails(name: &str, with: Value, input: Value) -> String {
    call_in(&open_session(), name, with, input).expect_err(name)
}

fn people() -> Value {
    json!([{"name": "Ada", "team": "core", "age": 36}, {"name": "Bo", "team": "web", "age": 17}, {"name": "Cy", "team": "core", "age": 52}])
}

#[test]
fn list_nodes() {
    let adults = call(
        "core.filter",
        json!({"condition": "${ .age >= 18 }"}),
        people(),
    );
    assert_eq!(adults.as_array().map(Vec::len), Some(2));
    assert_eq!(
        call(
            "core.limit",
            json!({"maxItems": "1", "keep": "last"}),
            people()
        )[0]["name"],
        "Cy"
    );
    assert_eq!(
        call(
            "core.sort",
            json!({"key": "age", "order": "desc"}),
            people()
        )[0]["name"],
        "Cy"
    );
    assert_eq!(
        call("core.removeDuplicates", json!({"key": "team"}), people())
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        call(
            "core.renameKeys",
            json!({"from": "name", "to": "who"}),
            people()
        )[0]["who"],
        "Ada"
    );
    assert_eq!(
        call(
            "core.splitOut",
            json!({"field": "t"}),
            json!({"id": 1, "t": [1, 2]})
        ),
        json!([{"id": 1, "t": 1}, {"id": 1, "t": 2}])
    );
    assert_eq!(
        call("core.aggregate", json!({"field": "name"}), people()),
        json!([{"name": ["Ada", "Bo", "Cy"]}])
    );
    assert_eq!(
        call(
            "core.summarize",
            json!({"splitBy": "team", "fields": [{"field": "age", "operation": "sum"}, {"field": "name", "operation": "concatenate"}]}),
            people()
        ),
        json!([{"team": "core", "sum_age": 88, "concatenated_name": "Ada,Cy"}, {"team": "web", "sum_age": 17, "concatenated_name": "Bo"}])
    );
}

#[test]
fn merge_and_compare() {
    let inputs = json!([[{"id": 1, "a": "x"}, {"id": 2, "a": "y"}], [{"id": 2, "b": "z"}]]);
    let merge = |mode: &str| {
        call(
            "core.merge",
            json!({"mode": mode, "key": "id"}),
            inputs.clone(),
        )
    };
    assert_eq!(merge("append").as_array().map(Vec::len), Some(3));
    assert_eq!(
        merge("position"),
        json!([{"id": 2, "a": "x", "b": "z"}, {"id": 2, "a": "y"}])
    );
    assert_eq!(merge("key"), json!([{"id": 2, "a": "y", "b": "z"}]));
    assert_eq!(merge("all").as_array().map(Vec::len), Some(2));
    let compared = call(
        "core.compareDatasets",
        json!({"key": "id", "inputs": [[{"id": 1}, {"id": 2, "v": 1}, {"id": 3}], [{"id": 2, "v": 2}, {"id": 3}, {"id": 4}]]}),
        Value::Null,
    );
    assert_eq!(compared["inAOnly"], json!([{"id": 1}]));
    assert_eq!(compared["inBOnly"], json!([{"id": 4}]));
    assert_eq!(compared["same"], json!([{"id": 3}]));
    assert_eq!(compared["different"][0]["b"]["v"], 2);
}

#[test]
fn dates() {
    let date = |with: Value| call("core.dateTime", with, Value::Null)[0].clone();
    let with = |operation: &str| json!({"operation": operation, "value": "2024-01-31T10:30:00Z"});
    assert_eq!(
        date(
            json!({"operation": "format", "value": "2024-01-31", "format": "dd/MM/yyyy 'at' HH:mm"})
        )["formattedDate"],
        "31/01/2024 at 00:00"
    );
    let mut add = with("add");
    add["unit"] = json!("months");
    assert_eq!(date(add)["newDate"], "2024-02-29T10:30:00.000Z");
    let mut difference = with("difference");
    difference["endDate"] = json!("2024-03-01T10:30:00Z");
    assert_eq!(date(difference)["timeDifference"], 30);
    assert_eq!(date(with("extract"))["year"], 2024);
    let mut round = with("round");
    round["unit"] = json!("month");
    assert_eq!(date(round)["roundedDate"], "2024-01-01T00:00:00.000Z");
    assert!(
        fails(
            "core.dateTime",
            json!({"operation": "format", "value": "soon"}),
            Value::Null
        )
        .contains("cannot read")
    );
}

#[test]
fn crypto_jwt_and_totp_match_published_values() {
    let hash = |kind: &str| {
        call(
            "core.crypto",
            json!({"action": "hash", "type": kind, "value": "abc"}),
            Value::Null,
        )[0]["data"]
            .clone()
    };
    assert_eq!(hash("MD5"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(hash("SHA1"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        hash("SHA256"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // RFC 4231, test case 2.
    let mac = call(
        "core.crypto",
        json!({"action": "hmac", "value": "what do ya want for nothing?", "secret": "Jefe"}),
        Value::Null,
    );
    assert_eq!(
        mac[0]["data"],
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert_eq!(
        call("core.crypto", json!({}), Value::Null)[0]["data"]
            .as_str()
            .map(str::len),
        Some(36)
    );
    assert_eq!(
        call(
            "core.crypto",
            json!({"type": "ascii", "length": 20}),
            Value::Null
        )[0]["data"]
            .as_str()
            .map(str::len),
        Some(20)
    );

    // RFC 6238, the SHA1 secret "12345678901234567890" at time 59.
    let totp = call(
        "core.totp",
        json!({"secret": "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "digits": 8, "time": 59}),
        Value::Null,
    );
    assert_eq!(totp[0]["token"], "94287082");

    let token = call(
        "core.jwt",
        json!({"secret": "s3cret", "claims": {"sub": "ada"}}),
        Value::Null,
    )[0]["token"]
        .clone();
    let verify = |secret: &str, token: &Value| {
        call_in(
            &open_session(),
            "core.jwt",
            json!({"operation": "verify", "secret": secret, "token": token}),
            Value::Null,
        )
    };
    assert_eq!(
        verify("s3cret", &token).unwrap()[0]["payload"]["sub"],
        "ada"
    );
    assert!(
        verify("wrong", &token)
            .unwrap_err()
            .contains("invalid signature")
    );
    let expired = call(
        "core.jwt",
        json!({"secret": "s", "claims": {"exp": 1}}),
        Value::Null,
    )[0]["token"]
        .clone();
    assert!(verify("s", &expired).unwrap_err().contains("expired"));
    let unsigned = json!("eyJhbGciOiJub25lIn0.eyJzdWIiOiJhZGEifQ.");
    assert!(verify("s3cret", &unsigned).is_err());
}

#[test]
fn markup() {
    let page =
        json!({"html": "<ul><li><a href='/a'>One</a></li><li><a href='/b'>Two</a></li></ul>"});
    let extracted = call(
        "core.html",
        json!({"operation": "extract", "selectors": [{"key": "links", "selector": "a", "attribute": "href", "all": true}, {"key": "first", "selector": "li"}]}),
        page,
    );
    assert_eq!(extracted, json!([{"links": ["/a", "/b"], "first": "One"}]));
    let generated = call(
        "core.html",
        json!({"template": "<b>{{ name }}</b>"}),
        json!({"name": "<x>"}),
    );
    assert_eq!(generated[0]["html"], "<b>&lt;x&gt;</b>");
    assert_eq!(
        call(
            "core.html",
            json!({"operation": "table"}),
            json!([{"a": 1}])
        )[0]["table"],
        "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table>"
    );

    let xml = call(
        "core.xml",
        json!({"root": "r"}),
        json!({"b": ["1 & 2", "3"], "c": {"$": {"id": "7"}, "_": "t"}}),
    )[0]["data"]
        .clone();
    assert_eq!(xml, "<r><b>1 &amp; 2</b><b>3</b><c id=\"7\">t</c></r>");
    let parsed = call(
        "core.xml",
        json!({"operation": "xmlToJson"}),
        json!({"data": xml}),
    );
    assert_eq!(
        parsed,
        json!([{"r": {"b": ["1 & 2", "3"], "c": {"$": {"id": "7"}, "_": "t"}}}])
    );
    assert!(
        fails(
            "core.xml",
            json!({"operation": "xmlToJson", "xml": "<a><b></a>"}),
            Value::Null
        )
        .contains("XML")
    );

    let html = call(
        "core.markdown",
        json!({"markdown": "# Hi\n\nSome **bold**"}),
        Value::Null,
    )[0]["data"]
        .clone();
    assert_eq!(html, "<h1>Hi</h1>\n<p>Some <strong>bold</strong></p>");
    let markdown = call(
        "core.markdown",
        json!({"operation": "htmlToMarkdown"}),
        json!({"html": html}),
    );
    assert_eq!(markdown[0]["data"], "# Hi\n\nSome **bold**");
    let list = call(
        "core.markdown",
        json!({"operation": "htmlToMarkdown", "html": "<ol><li>a</li><li><a href='u'>b</a></li></ol>"}),
        Value::Null,
    );
    assert_eq!(list[0]["data"], "1. a\n2. [b](u)");
}

#[test]
fn feeds() {
    let read = |feed: &'static str| {
        futures_executor::block_on(run(
            "core.rss",
            &json!({"url": "https://example.com/feed"}),
            &Value::Null,
            &open_session(),
            &FeedHost(feed),
        ))
    };
    let rss = read(
        "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>t</title><item><title>A &amp; B</title><link>https://example.com/a</link><description><![CDATA[<p>x</p>]]></description></item></channel></rss>",
    );
    assert_eq!(
        rss,
        Ok(json!([{"title": "A & B", "link": "https://example.com/a", "content": "<p>x</p>"}]))
    );
    let atom = read(
        "<feed xmlns=\"http://www.w3.org/2005/Atom\"><entry><title>E</title><link href=\"https://example.com/e\"/><author><name>Ada</name></author></entry></feed>",
    );
    assert_eq!(
        atom,
        Ok(json!([{"title": "E", "link": "https://example.com/e", "creator": "Ada"}]))
    );
    assert!(read("<html><body/></html>").is_err());
}

#[test]
fn files_archives_and_images() {
    let csv = call("core.convertToFile", json!({"operation": "csv"}), people());
    let rows = call(
        "core.extractFromFile",
        json!({"operation": "csv"}),
        csv.clone(),
    );
    assert_eq!(rows[2], json!({"age": "52", "name": "Cy", "team": "core"}));
    let zipped = call("core.compression", json!({}), csv.clone());
    assert_eq!(zipped[0]["file"]["fileName"], "archive.zip");
    let unzipped = call(
        "core.compression",
        json!({"operation": "decompress"}),
        zipped,
    );
    assert_eq!(unzipped[0]["file"], csv[0]["file"]);

    let image = call(
        "core.editImage",
        json!({"width": 40, "height": 20, "color": "#ff0000"}),
        Value::Null,
    );
    let info = |image: &Value| {
        call(
            "core.editImage",
            json!({"operation": "information"}),
            image.clone(),
        )[0]
        .clone()
    };
    assert_eq!(
        (
            info(&image)["width"].clone(),
            info(&image)["height"].clone()
        ),
        (json!(40), json!(20))
    );
    let rotated = call(
        "core.editImage",
        json!({"operation": "rotate", "degrees": 90}),
        image.clone(),
    );
    assert_eq!(info(&rotated)["width"], 20);
    let cropped = call(
        "core.editImage",
        json!({"operation": "crop", "x": 30, "width": 40, "height": 5, "format": "jpeg"}),
        image,
    );
    assert_eq!(
        (
            info(&cropped)["width"].clone(),
            info(&cropped)["format"].clone()
        ),
        (json!(10), json!("jpeg"))
    );
    assert!(fails("core.editImage", json!({"width": 100000}), Value::Null).contains("between"));
}

#[test]
fn files_stay_inside_their_folder() {
    let folder = std::env::temp_dir().join(format!("ows-core-nodes-files-{}", std::process::id()));
    let outside = folder.with_extension("outside");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let session = open_session().with_files_in(folder.clone());
    let write = |path: &str| {
        call_in(
            &session,
            "core.readWriteFile",
            json!({"path": path}),
            json!({"a": 1}),
        )
    };
    assert!(write("sub/ok.json").is_ok());
    assert!(folder.join("sub/ok.json").is_file());
    for path in [
        "../x",
        "/etc/x",
        "a/../../x",
        "~/x",
        "repo/.git/config",
        "repo/.GIT./config",
        "repo/GIT~1/config",
        "C:\\x",
    ] {
        assert!(write(path).is_err(), "{path} was accepted");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
        assert!(write("link/x").is_err(), "wrote through a link");
        assert!(!outside.join("x").exists());
    }
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}

#[test]
fn programs_are_off_unless_allowed() {
    let session = open_session();
    {
        let (name, with) = ("core.ssh", json!({"host": "localhost", "command": "true"}));
        assert!(
            call_in(&session, name, with, Value::Null)
                .unwrap_err()
                .contains("off by default")
        );
    }
    let run = futures_executor::block_on(run_command("true", &[], &session));
    assert!(
        run.err()
            .is_some_and(|error| error.contains("off by default"))
    );
}

#[test]
fn git_keeps_history_in_the_files_folder() {
    let folder = std::env::temp_dir().join(format!("ows-core-nodes-git-{}", std::process::id()));
    let session = open_session().with_files_in(folder.clone());
    let git = |with: Value| call_in(&session, "core.git", with, Value::Null);
    git(json!({"operation": "init"})).unwrap();
    call_in(
        &session,
        "core.readWriteFile",
        json!({"path": "repo/a.txt"}),
        json!("hi"),
    )
    .unwrap();
    assert_eq!(
        git(json!({})).unwrap(),
        json!([{"status": "??", "path": "a.txt"}])
    );
    git(json!({"operation": "add"})).unwrap();
    git(json!({"operation": "commit", "message": "first"})).unwrap();
    assert_eq!(
        git(json!({"operation": "log"})).unwrap()[0]["message"],
        "first"
    );
    assert!(git(json!({"operation": "clone", "url": "file:///etc", "repository": "c"})).is_err());
    assert!(git(json!({"operation": "status", "repository": "."})).is_err());
    // Files that look like a repository must not be taken for one: their config could run programs.
    for path in ["bare/HEAD", "bare/config", "bare/objects/x", "bare/refs/x"] {
        call_in(
            &session,
            "core.readWriteFile",
            json!({"path": path}),
            json!("x"),
        )
        .unwrap();
    }
    assert!(
        git(json!({"operation": "status", "repository": "bare"}))
            .unwrap_err()
            .contains("not a repository")
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn state_and_checks() {
    let session = Session::default();
    let table = |with: Value| call_in(&session, "core.dataTable", with, Value::Null).unwrap();
    table(json!({"values": {"name": "a", "n": 1}}));
    table(json!({"operation": "upsert", "filter": {"name": "b"}, "values": {"n": 2}}));
    assert_eq!(
        table(json!({"operation": "update", "filter": {"name": "a"}, "values": {"n": 9}}))[0]["n"],
        9
    );
    assert_eq!(
        table(json!({"operation": "get"})).as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        table(json!({"operation": "delete", "filter": {"n": "2"}}))
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert!(
        call_in(
            &session,
            "core.dataTable",
            json!({"operation": "delete"}),
            Value::Null
        )
        .is_err()
    );

    call_in(
        &session,
        "core.timeSaved",
        json!({"minutes": 5}),
        Value::Null,
    )
    .unwrap();
    call_in(
        &session,
        "core.executionData",
        json!({"data": {"id": "7"}}),
        Value::Null,
    )
    .unwrap();
    assert_eq!(
        (
            session.minutes_saved(),
            session.execution_data()["id"].clone()
        ),
        (5, json!("7"))
    );

    let text =
        json!({"text": "mail ada@example.com, card 4111 1111 1111 1111, order 1234567890123"});
    let checked = call("core.guardrails", json!({"pii": true}), text.clone());
    assert_eq!(checked[0]["passed"], false);
    let cleaned = call(
        "core.guardrails",
        json!({"operation": "sanitize", "pii": true, "keywords": ["ORDER"]}),
        text,
    );
    assert_eq!(
        cleaned[0]["text"],
        "mail <EMAIL>, card <CREDITCARD>, <KEYWORD> 1234567890123"
    );
    assert!(
        fails("core.guardrails", json!({"jailbreak": true}), Value::Null)
            .contains("language model")
    );

    assert_eq!(
        call(
            "core.chat",
            json!({"operation": "send", "message": "hi"}),
            Value::Null
        ),
        json!([{"message": "hi"}])
    );
    assert_eq!(
        call("core.chat", json!({"message": "hi?"}), Value::Null),
        json!([{"chatInput": "yes"}])
    );
    assert!(
        fails(
            "core.debugHelper",
            json!({"throwError": true, "message": "boom"}),
            Value::Null
        )
        .contains("boom")
    );
    assert!(
        fails(
            "core.evaluation",
            json!({"values": {"score": "high"}}),
            Value::Null
        )
        .contains("number")
    );
}

#[test]
fn javascript() {
    let code = |code: &str, input: Value| {
        futures_executor::block_on(run_code(code, &input, &json!({"k": 2}), &Value::Null))
    };
    assert_eq!(code("return $input.all();", people()), Ok(people()));
    assert_eq!(
        code(
            "return { total: items.reduce((sum, item) => sum + item.json.age, 0) * $args.k };",
            people()
        ),
        Ok(json!({"total": 210}))
    );
    assert_eq!(
        code(
            "for (item of $input.all()) item.json.ok = true; return $json;",
            json!({"a": 1})
        ),
        Ok(json!({"a": 1, "ok": true}))
    );
    assert_eq!(
        code("return await Promise.resolve([1]);", Value::Null),
        Ok(json!([1]))
    );
    assert!(
        code("$input.all();", Value::Null)
            .unwrap_err()
            .contains("return")
    );
    assert!(
        code("throw new Error('no');", Value::Null)
            .unwrap_err()
            .contains("no")
    );
    assert!(code("return (", Value::Null).is_err());
    // Nothing of the computer is in reach.
    assert_eq!(
        code(
            "return [typeof require, typeof process, typeof fetch, typeof std, typeof os];",
            Value::Null
        ),
        Ok(json!(vec!["undefined"; 5]))
    );
    assert!(
        code(
            "const all = []; while (true) all.push('x'.repeat(1000000));",
            Value::Null
        )
        .is_err()
    );
    let loops = code("while (true) {}", Value::Null).unwrap_err();
    assert!(loops.contains("longer than"), "{loops}");
    assert!(
        fails(
            "core.aiTransform",
            json!({"instructions": "sum"}),
            Value::Null
        )
        .contains("language model")
    );
}

#[test]
fn what_runs_per_item_is_left_for_the_node_to_evaluate() {
    assert!(is_raw_parameter("core.redis", "key"));
    assert!(is_raw_parameter("core.mongodb", "query"));
    assert!(is_raw_parameter("core.postgres", "columns"));
    // Elsewhere the same names are ordinary parameters.
    assert!(!is_raw_parameter("core.jwt", "key"));
    assert!(!is_raw_parameter("core.convertToFile", "columns"));
    assert!(!is_raw_parameter("core.redis", "credentials"));
}
