//! 真实 demo 文件的非 GUI 端到端（2026.12.9 全功能验收 §3.2）。
//!
//! 链路：磁盘文件 → 定位（方法/语句）→ 渲染 → 断言 SQL 片段 + 参数。
//! 缺件必须显式失败，绝不静默跳过——否则全 SKIP 会报绿。
//!
//! 跑法：
//!
//! ```text
//! cargo test --test demo_e2e -- --nocapture
//! ```
//!
//! demo 仓路径多级回退：主仓 `../`、工作树 `../../` / `../../../`。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use openidea_plugin_mybatis_plus_sql_visualizer::analyze::{self, entity, sources};
use openidea_plugin_mybatis_plus_sql_visualizer::core::{self, annotation, dialect, log, xml};

fn demo_root() -> PathBuf {
    for up in ["../", "../../", "../../../"] {
        let p = Path::new(up).join("mybatis-plus-sql-visualizer-demo");
        if p.is_dir() {
            return p;
        }
    }
    panic!("找不到 mybatis-plus-sql-visualizer-demo（多级回退都失败）；检查是否已 clone");
}

fn read(rel: &str) -> String {
    let path = demo_root().join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("夹具缺失/不可读: {} ({e})", path.display()))
}

fn mysql() -> &'static dialect::Dialect {
    // 名字是 "MySQL"（大小写敏感）；`resolve` 会归一化，面板走的就是它。
    dialect::resolve("mysql").expect("mysql dialect 必须存在")
}

/// 方法体内唯一的 wrapper 链。caret 取方法签名行内。
fn chain_of(java: &str, signature: &str) -> String {
    let at = java
        .find(signature)
        .unwrap_or_else(|| panic!("找不到方法签名: {signature}"));
    sources::method_chain_at(java, at + signature.len() / 2)
        .unwrap_or_else(|| panic!("{signature} 内没有唯一的 wrapper 链"))
}

fn entity_columns(rel: &str, class: &str) -> (analyze::EntityColumns, bool) {
    let text = read(rel);
    let model = entity::parse_entity_chain(class, &[&text]);
    (model.columns(), !model.fully_declared())
}

#[test]
fn n1_xml_dynamic_where_renders_three_conditions() {
    let xml = read("mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml");
    let out = xml::render_statement(
        &xml,
        "selectUserListByXml",
        &json!({"username": "ad", "status": 1, "age": 18}),
    );
    assert_eq!(
        out.confidence,
        xml::Confidence::Exact,
        "{}",
        out.reason_lines().join("\n")
    );
    for frag in [
        "username like concat('%', ?, '%')",
        "status = ?",
        "age >= ?",
        "order by id desc",
    ] {
        assert!(out.sql.contains(frag), "缺片段 {frag:?}\nSQL: {}", out.sql);
    }
}

#[test]
fn n2_n3_n4_xml_dynamic_tags() {
    let xml = read("mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml");

    let batch = xml::render_statement(&xml, "selectUserBatchByIds", &json!({"ids": [1, 2, 3]}));
    assert_eq!(batch.confidence, xml::Confidence::Exact);
    assert!(batch.sql.contains("id in"), "SQL: {}", batch.sql);
    assert_eq!(batch.sql.matches('?').count(), 3, "SQL: {}", batch.sql);
    assert!(batch.sql.contains("and deleted = 0"), "SQL: {}", batch.sql);

    let update = xml::render_statement(
        &xml,
        "updateUserByXml",
        &json!({"username": "zhaoliu", "age": 28, "id": 7}),
    );
    assert_eq!(update.confidence, xml::Confidence::Exact);
    for frag in [
        "SET username = ?",
        "update_time = now()",
        "where id = ? and deleted = 0",
    ] {
        assert!(
            update.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            update.sql
        );
    }

    let trim = xml::render_statement(
        &xml,
        "selectUserByTrim",
        &json!({"username": "ad", "roleId": 3}),
    );
    for frag in ["username = ?", "and role_id = ?"] {
        assert!(
            trim.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            trim.sql
        );
    }

    let choose = xml::render_statement(&xml, "selectUserByChoose", &json!({"status": 1}));
    assert!(
        choose.sql.contains("where deleted = 0") && choose.sql.contains("and status = 1"),
        "choose 应走 <otherwise>：{}",
        choose.sql
    );

    let bind = xml::render_statement(&xml, "selectUserByBind", &json!({"keyword": "ad"}));
    assert!(bind.sql.contains("username like ?"), "SQL: {}", bind.sql);
    assert_eq!(bind.params, vec![json!("%ad%")]);
}

#[test]
fn n5_annotation_select_keeps_placeholder_then_binds() {
    let java =
        read("mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/mapper/UserMapper.java");
    let stmt = annotation::parse_annotations(&java)
        .into_iter()
        .find(|s| s.method_name.as_deref() == Some("selectByAnnotationId"))
        .expect("selectByAnnotationId 未解析到");
    let out = annotation::render_annotated(&stmt, &json!({"id": 1}));
    assert_eq!(out.confidence, xml::Confidence::Exact);
    assert!(out.sql.contains("WHERE id = ?"), "SQL: {}", out.sql);
    assert_eq!(out.params, vec![json!(1)]);
    let bound = core::params::bind(&out.sql, &out.params, mysql());
    assert!(bound.sql.contains("WHERE id = 1"), "SQL: {}", bound.sql);
}

/// 校准用探针：`cargo test --test demo_e2e probe_wrapper_sql -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints SQL, asserts nothing"]
fn probe_xml_sql() {
    let xml = read("mybatis-plus-demo/src/main/resources/mapper/UserMapper.xml");
    for (id, params) in [
        (
            "selectUserListByXml",
            json!({"username": "ad", "status": 1, "age": 18}),
        ),
        ("selectUserBatchByIds", json!({"ids": [1, 2, 3]})),
        (
            "updateUserByXml",
            json!({"username": "zhaoliu", "age": 28, "id": 7}),
        ),
        ("selectUserByTrim", json!({"username": "ad", "roleId": 3})),
        ("selectUserByChoose", json!({"status": 1})),
        ("selectUserByBind", json!({"keyword": "ad"})),
    ] {
        let out = xml::render_statement(&xml, id, &params);
        println!(
            "=== {id} [{:?}]\n{}\nparams: {:?}\n",
            out.confidence, out.sql, out.params
        );
    }
}

/// 校准用探针：`cargo test --test demo_e2e probe_wrapper_sql -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints SQL, asserts nothing"]
fn probe_wrapper_sql() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    for sig in [
        "public List<User> listByRangeConditions",
        "public List<User> listByLikeFamily",
        "public List<User> listByOrNesting",
        "public int deleteByLambdaDeleteWrapper",
    ] {
        let chain = chain_of(&java, sig);
        let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
        println!(
            "=== {sig}\n{}\nkeys: {:?}\n",
            out.output.sql, out.output.message_keys
        );
    }
}

#[test]
fn n9_wrapper_range_conditions_from_real_service() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public List<User> listByRangeConditions");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    // 常量实参（1 / 200）直接内联；变量实参（low / high）留 `?`。这是参考实现的口径。
    for frag in [
        "id >= 1",
        "age < 200",
        "age NOT BETWEEN ? AND ?",
        "email IS NOT NULL",
        "role_id IS NULL",
        "deleted = 0",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}\nkeys: {:?}",
            out.output.sql,
            out.output.message_keys
        );
    }
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.param_value"),
        "变量实参应留参数待填说明: {:?}",
        out.output.message_keys
    );
}

#[test]
fn n10_wrapper_like_family_inlines_literal_patterns() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public List<User> listByLikeFamily");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    // 只有变量 keyword 留 `?`；三处字符串常量按 like 方向内联成带通配符的字面量。
    for frag in [
        "username LIKE ?",
        "email NOT LIKE '%test%'",
        "password NOT LIKE '123%'",
        "remark NOT LIKE '%tmp'",
        "deleted = 0",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            out.output.sql
        );
    }
}

#[test]
fn n12_wrapper_or_nesting_keeps_groups() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public List<User> listByOrNesting");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    for frag in [
        "status = 1",
        "OR (username = ? AND email LIKE ?)",
        "OR age > 60",
        "OR age < 18",
        "OR (dept_id IN (1, 2, 3) AND role_id <> 9)",
        "deleted = 0",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            out.output.sql
        );
    }
}

/// `deleteByLambdaDeleteWrapper` 的链是 `LambdaUpdateWrapper`，不是 Delete 包装器：
/// 渲染成 WHERE 片段（partial），DELETE 语句本身由 mapper 提供。这是一条口径观察，
/// 不是缺陷——验收记录里要写清「名字叫 delete，但链类型决定形态」。
#[test]
fn n13_delete_named_method_with_update_chain_is_fragment_only() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public int deleteByLambdaDeleteWrapper");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    for frag in [
        "status = ?",
        "email LIKE ?",
        "(role_id IS NULL OR dept_id = 0)",
        "version = ?",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            out.output.sql
        );
    }
    assert_eq!(out.output.confidence, xml::Confidence::Partial);
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.update_fragment_only"),
        "keys: {:?}",
        out.output.message_keys
    );
}

#[test]
fn n11_wrapper_update_injects_version_and_stays_fragment_only() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public int updateIncrDecr");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    for frag in ["dept_id = ?", "version = ?"] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}\nkeys: {:?}",
            out.output.sql,
            out.output.message_keys
        );
    }
    assert_eq!(out.output.confidence, xml::Confidence::Partial);
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.update_fragment_only"),
        "keys: {:?}",
        out.output.message_keys
    );
}

#[test]
fn n17_real_log_parses_nine_entries() {
    let text = read("mybatis-plus-demo/panel-acceptance-20261205.log");
    let analysis = log::parse(&text, &log::ParseOptions::default());
    assert_eq!(
        analysis.entries.len(),
        9,
        "entries: {:#?}",
        analysis.entries
    );
    assert_eq!(analysis.slow.len(), 1, "3.6 s 那条应进 slow");
    let update = analysis
        .entries
        .iter()
        .find(|e| e.sql.starts_with("UPDATE user"))
        .expect("updateUserByXml 未解析");
    assert_eq!(update.affected_rows, Some(1));
}
