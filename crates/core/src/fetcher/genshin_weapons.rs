//! 《原神》武器图标的公开索引，来自米游社「观测枢」的武器图鉴。
//!
//! 原神的抽卡记录既没有武器 ID 也没有图标，没有装备过的武器只能按名称从这里查找。请求不带任何凭证
//! 与设备标识。

use reqwest::Client;
use serde_json::Value;

use super::{FetchError, data_array, execute, item_icon};
use crate::models::ItemIcon;

/// 读取图鉴中的全部武器，共 1 次请求，失败时不重试。
///
/// `item_id` 是图鉴自己的词条编号，不是武器 ID。`http` 不能带有默认的 Cookie 或设备请求头。
pub(crate) async fn fetch_genshin_weapon_index(
    http: &Client,
    url: reqwest::Url,
) -> Result<Vec<ItemIcon>, FetchError> {
    parse_index(&execute(http, http.get(url).build()?).await?)
}

/// `data.list` 是频道，各频道的 `list` 是词条。个别词条不完整时跳过，一件都没有才报错。
fn parse_index(envelope: &Value) -> Result<Vec<ItemIcon>, FetchError> {
    let weapons: Vec<_> = data_array(envelope, "list")?
        .iter()
        .filter_map(|channel| channel.get("list")?.as_array())
        .flatten()
        .filter_map(|entry| item_icon(entry, "content_id", "title"))
        .collect();
    if weapons.is_empty() {
        return Err(FetchError::InvalidResponse("武器图鉴中没有武器".to_owned()));
    }
    Ok(weapons)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fetcher::constants::GENSHIN_WEAPON_INDEX_URL;

    fn index(entries: Value) -> Value {
        let channel = json!({ "id": 5, "name": "武器", "children": [], "list": entries });
        json!({ "retcode": 0, "message": "OK", "data": { "list": [channel] } })
    }

    #[test]
    fn incomplete_entries_are_skipped() {
        let weapon = |item_id, name: &str, icon: &str| ItemIcon {
            item_id,
            name: name.to_owned(),
            icon: icon.to_owned(),
        };
        let parsed = parse_index(&index(json!([
            {
                "content_id": 510_715, "title": "春潮", "icon": "https://example.com/a.png",
                "ext": "{}", "summary": "春潮", "corner_mark": "None"
            },
            { "content_id": "2109", "title": " 天空之刃 ", "icon": "https://example.com/b.jpg" },
            { "content_id": 1, "title": "没有图标", "icon": "" },
            { "content_id": 2, "title": "", "icon": "https://example.com/c.png" },
            { "content_id": -3, "title": "编号异常", "icon": "https://example.com/d.png" },
            { "title": "没有编号", "icon": "https://example.com/e.png" },
            "garbage"
        ])));
        assert_eq!(
            parsed.unwrap(),
            [
                weapon(510_715, "春潮", "https://example.com/a.png"),
                weapon(2109, "天空之刃", "https://example.com/b.jpg"),
            ],
            "名称两端的空白会妨碍查找"
        );
    }

    #[test]
    fn changed_schemas_are_an_error() {
        for envelope in [
            index(json!([])),
            index(json!([{ "content_id": 1 }])),
            index(Value::Null),
            json!({ "data": { "list": [] } }),
            json!({ "data": {} }),
        ] {
            let err = parse_index(&envelope).unwrap_err();
            assert_eq!(err.code(), "INVALID_RESPONSE", "{envelope}");
        }
    }

    #[test]
    fn only_the_weapon_channel_is_requested() {
        assert_eq!(
            GENSHIN_WEAPON_INDEX_URL,
            "https://api-static.mihoyo.com/common/blackboard/ys_obc/v1/home/content/list\
             ?app_sn=ys_obc&channel_id=5"
        );
    }
}
