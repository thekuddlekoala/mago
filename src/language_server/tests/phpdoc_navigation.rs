use serde_json::Value;

use mago_database::file::File;

use crate::language_server::position::position_at_offset;

use super::harness::Harness;

const LIBRARY: &str = r"<?php
namespace Lib;

/** @template T */
interface Contract {}

/** @template T */
final class Box {}

final class Item {}

final class Thing {}

final class T {}
";

const SOURCE: &str = r"<?php
namespace App;

use Lib\Box;
use Lib\Contract;
use Lib\Item;
use Lib\T;
use Lib\Thing as Alias;

/**
 * @template T
 *
 * @implements Contract<T>
 */
final class Holder implements Contract
{
    /**
     * @param Alias $thing
     * @param T $value
     *
     * @return Box<Item>
     */
    public function hold(Alias $thing, mixed $value): Box
    {
        return new Box();
    }
}
";

async fn at(h: &mut Harness, method: &str, marker: &str, delta: usize) -> Value {
    let file = File::ephemeral(b"b.php".as_slice().into(), SOURCE.as_bytes().to_vec().into());
    let position = position_at_offset(&file, (SOURCE.find(marker).unwrap() + delta) as u32);
    h.at(method, "b.php", position.line, position.character).await
}

fn target(location: &Value) -> (String, u64) {
    let uri = location["uri"].as_str().unwrap();
    (uri.rsplit('/').next().unwrap().to_owned(), location["range"]["start"]["line"].as_u64().unwrap())
}

#[tokio::test]
async fn phpdoc_class_names_navigate_like_code_references() {
    let mut h = Harness::start(&[("a.php", LIBRARY), ("b.php", SOURCE)]).await;

    let hover = at(&mut h, "textDocument/hover", "@param Alias", 8).await;
    assert!(hover["contents"]["value"].as_str().unwrap().contains("final class Thing"), "{hover}");
    let start = SOURCE.find("@param Alias").unwrap() + 7;
    let file = File::ephemeral(b"b.php".as_slice().into(), SOURCE.as_bytes().to_vec().into());
    assert_eq!(hover["range"]["start"]["character"], position_at_offset(&file, start as u32).character, "{hover}");

    for (marker, delta, line) in [("@param Alias", 8, 11), ("@return Box<Item>", 9, 7), ("@return Box<Item>", 13, 9)] {
        let definition = at(&mut h, "textDocument/definition", marker, delta).await;
        assert_eq!(target(&definition), ("a.php".to_owned(), line), "{marker}+{delta}: {definition}");
    }

    let implementations = at(&mut h, "textDocument/implementation", "@implements Contract<T>", 13).await;
    assert_eq!(implementations.as_array().unwrap().iter().map(target).collect::<Vec<_>>(), [("b.php".to_owned(), 14)]);

    let hierarchy = at(&mut h, "textDocument/prepareTypeHierarchy", "@implements Contract<T>", 13).await;
    assert_eq!(hierarchy[0]["name"], "Lib\\Contract", "{hierarchy}");

    let position = position_at_offset(&file, (SOURCE.find("@return Box<Item>").unwrap() + 9) as u32);
    let references = h
        .request(
            "textDocument/references",
            serde_json::json!({
                "textDocument": { "uri": h.url("b.php") },
                "position": { "line": position.line, "character": position.character },
                "context": { "includeDeclaration": true },
            }),
        )
        .await;
    let mut found: Vec<_> = references.as_array().unwrap().iter().map(target).collect();
    found.sort();
    let expected = [("a.php", 7), ("b.php", 3), ("b.php", 22), ("b.php", 24)];
    assert_eq!(found, expected.map(|(file, line)| (file.to_owned(), line)), "{references}");
}

#[tokio::test]
async fn phpdoc_templates_shadow_class_names() {
    let mut h = Harness::start(&[("a.php", LIBRARY), ("b.php", SOURCE)]).await;
    for marker in ["@param T $value", "@implements Contract<T>"] {
        let delta = marker.rfind('T').unwrap();
        for method in ["textDocument/definition", "textDocument/hover"] {
            let result = at(&mut h, method, marker, delta).await;
            assert!(result.is_null(), "{method} {marker}: {result}");
        }
    }
}
