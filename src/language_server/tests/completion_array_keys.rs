use serde_json::{Value, json};
use tower_lsp_server::gen_lsp_types::TextEdit;

use mago_database::file::File;

use crate::language_server::position::{offset_at_position, position_at_offset};

use super::harness::Harness;

struct Completion {
    source: String,
    items: Vec<Value>,
}

impl Completion {
    fn labels(&self) -> Vec<&str> {
        self.items.iter().map(|item| item["label"].as_str().unwrap()).collect()
    }

    fn apply(&self, label: &str) -> String {
        let item = self.items.iter().find(|item| item["label"] == label).unwrap_or_else(|| panic!("{label}"));
        let file = File::ephemeral(b"a.php".as_slice().into(), self.source.as_bytes().to_vec().into());
        let edit: TextEdit = serde_json::from_value(item["textEdit"].clone()).unwrap();
        let mut result = self.source.clone();
        result.replace_range(
            offset_at_position(&file, edit.range.start) as usize..offset_at_position(&file, edit.range.end) as usize,
            &edit.new_text,
        );
        result
    }
}

async fn complete(marked: &str, trigger: Option<&str>) -> Completion {
    let offset = marked.find('|').unwrap();
    let source = marked.replacen('|', "", 1);
    let mut h = Harness::start(&[("a.php", "<?php")]).await;
    h.open("a.php", &source).await;
    let file = File::ephemeral(b"a.php".as_slice().into(), source.as_bytes().to_vec().into());
    let position = position_at_offset(&file, offset as u32);
    let mut params = json!({
        "textDocument": { "uri": h.url("a.php") },
        "position": { "line": position.line, "character": position.character },
    });
    if let Some(trigger) = trigger {
        params["context"] = json!({ "triggerKind": 2, "triggerCharacter": trigger });
    }
    let result = h.request("textDocument/completion", params).await;
    Completion { source, items: result["items"].as_array().cloned().unwrap_or_default() }
}

const USER: &str = "<?php\nfunction run(): void {\n    $user = ['name' => 'Ada', 'age' => 36];\n";

#[tokio::test]
async fn bracket_offers_quoted_keys_of_a_local_shape() {
    for (marked, trigger, expected) in [
        (format!("{USER}    echo $user[|];\n}}\n"), Some("["), format!("{USER}    echo $user['name'];\n}}\n")),
        (format!("{USER}    echo $user[|"), None, format!("{USER}    echo $user['name'")),
    ] {
        let completion = complete(&marked, trigger).await;
        assert_eq!(completion.labels(), ["age", "name"], "{marked}");
        assert_eq!(completion.items[0]["detail"], "int(36)", "{marked}");
        assert_eq!(completion.apply("name"), expected);
    }
}

#[tokio::test]
async fn quotes_offer_escaped_keys_and_keep_the_typed_quote() {
    let completion = complete(&format!("{USER}    echo $user['na|'];\n}}\n"), None).await;
    assert_eq!(completion.labels(), ["age", "name"]);
    assert!(completion.apply("name").contains("echo $user['name'];"));

    let completion = complete(&format!("{USER}    echo $user[\"|\"];\n}}\n"), Some("\"")).await;
    assert!(completion.apply("age").contains("echo $user[\"age\"];"));

    let completion = complete(&format!("{USER}    echo $user['|"), Some("'")).await;
    assert!(completion.apply("name").ends_with("echo $user['name"));

    let source = "<?php\nfunction run(): void {\n    $a = ['it\\'s' => 1, 'a$b' => 2];\n    echo $a[|];\n}\n";
    let completion = complete(source, Some("[")).await;
    assert!(completion.apply("it's").contains("echo $a['it\\'s'];"));
    let completion = complete(&source.replace("$a[|]", "$a[\"|\"]"), Some("\"")).await;
    assert!(completion.apply("a$b").contains("echo $a[\"a\\$b\"];"));
}

#[tokio::test]
async fn keys_follow_docblock_shapes_nested_keys_properties_and_calls() {
    let cases = [
        (
            "<?php\n/** @param array{id: int, tags: list<string>} $row */\nfunction run(array $row): void { echo $row[|]; }\n",
            vec!["id", "tags"],
        ),
        (
            "<?php\nfunction run(): void {\n    $config = ['db' => ['host' => 'x', 'port' => 1]];\n    echo $config['db'][|];\n}\n",
            vec!["host", "port"],
        ),
        (
            "<?php\nfinal class Box {\n    /** @var array{debug: bool, level: int} */\n    private array $options = ['debug' => false, 'level' => 1];\n    public function run(): void { echo $this->options[|]; }\n}\n",
            vec!["debug", "level"],
        ),
        (
            "<?php\n/** @return array{theme: string} */\nfunction settings(): array { return ['theme' => 'dark']; }\necho settings()[|];\n",
            vec!["theme"],
        ),
        ("<?php\nfunction run(): void {\n    $pair = [10, 'a'];\n    echo $pair[|];\n}\n", vec!["0", "1"]),
    ];
    for (marked, expected) in cases {
        let completion = complete(marked, Some("[")).await;
        assert_eq!(completion.labels(), expected, "{marked}");
    }
}

#[tokio::test]
async fn unfinished_keys_read_the_last_known_type_of_the_variable() {
    let source =
        "<?php\nfunction run(): void {\n    $config = ['db' => ['host' => 'x', 'port' => 1]];\n    $config['db']['h|";
    let completion = complete(source, None).await;
    assert_eq!(completion.labels(), ["host", "port"]);
    assert!(completion.apply("host").ends_with("$config['db']['host"));
}

#[tokio::test]
async fn key_triggers_stay_quiet_without_a_known_shape() {
    for (marked, trigger) in [
        ("<?php\nfunction run(array $items): void { echo $items[|]; }\n", "["),
        ("<?php\n$values = [|];\n", "["),
        ("<?php\necho '|';\n", "'"),
        ("<?php\necho \"|\";\n", "\""),
    ] {
        let completion = complete(marked, Some(trigger)).await;
        assert!(completion.items.is_empty(), "{marked}: {:?}", completion.labels());
    }

    let completion = complete("<?php\nfunction run(array $items): void { echo $items[strl|]; }\n", None).await;
    assert!(completion.labels().contains(&"strlen"), "{:?}", completion.labels());
}
