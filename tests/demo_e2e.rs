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
use openidea_plugin_mybatis_plus_sql_visualizer::indexer;

fn demo_root() -> PathBuf {
    for up in ["../", "../../", "../../../"] {
        let p = Path::new(up).join("mybatis-plus-sql-visualizer-demo");
        if p.is_dir() {
            return p;
        }
    }
    panic!("找不到 mybatis-plus-sql-visualizer-demo（多级回退都失败）；检查是否已 clone");
}

/// Resolve a path inside the demo repo.
///
/// The demo repo regrouped its modules into family directories on 2026-12-18
/// (`refactor(struct)`: `orm/`, `legacy/`, `jpa/`, `framework/`, `runtime/`,
/// `repro/`), so a module path written `mybatis-plus-demo/...` first tries
/// `<root>/mybatis-plus-demo/...` and then one family level down
/// (`<root>/orm/mybatis-plus-demo/...`). Both layouts resolve; if neither
/// exists the direct path is returned so the panic names the path it tried.
fn resolve(rel: &str) -> PathBuf {
    let root = demo_root();
    let direct = root.join(rel);
    if direct.exists() {
        return direct;
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let candidate = entry.path().join(rel);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    direct
}

fn read(rel: &str) -> String {
    let path = resolve(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("夹具缺失/不可读: {} ({e})", path.display()))
}

/// A fixture that lives **in this repo** under `tests/fixtures/`, not in the
/// demo repo. Used for files the demo repo gitignores (`*.log`): they exist in a
/// developer's working copy but never reach a CI checkout, so a test that read
/// them from `demo_root()` passed locally and failed on every runner.
fn read_local(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("本仓夹具缺失/不可读: {} ({e})", path.display()))
}

fn mysql() -> &'static dialect::Dialect {
    // 名字是 "MySQL"（大小写敏感）；`resolve` 会归一化，面板走的就是它。
    dialect::resolve("mysql").expect("mysql dialect 必须存在")
}

/// 断言 SQL 片段时忽略换行和多余空白，只钉语义 token。
fn compact(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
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

/// `joinKindsAndOverloads` 有两条链；`method_chain_at` 按契约对多链方法返回
/// None，先走它，再按方法跨度内的链根依次取 `wrapper_chain_at`。
fn chains_of_multi(java: &str, signature: &str) -> Vec<String> {
    let at = java
        .find(signature)
        .unwrap_or_else(|| panic!("找不到方法签名: {signature}"));
    if let Some(chain) = sources::method_chain_at(java, at + signature.len() / 2) {
        return vec![chain];
    }
    let (start, end) =
        sources::method_span_at(java, at).unwrap_or_else(|| panic!("找不到方法体: {signature}"));
    sources::wrapper_chain_starts(java)
        .into_iter()
        .filter(|root| *root >= start && *root < end)
        .map(|root| {
            sources::wrapper_chain_at(java, root)
                .unwrap_or_else(|| panic!("{signature} 的链根 {root} 无法定位"))
        })
        .collect()
}

/// MPJ 主表 + 两个副表的真实投影：副表必须挂到 `related`，否则联表列无映射。
fn mpj_projection() -> (analyze::EntityColumns, bool) {
    let user = entity::parse_entity_chain(
        "UserDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/UserDO.java",
        )],
    );
    let address = entity::parse_entity_chain(
        "AddressDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/AddressDO.java",
        )],
    );
    let area = entity::parse_entity_chain(
        "AreaDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/AreaDO.java",
        )],
    );
    let derived = !user.fully_declared();
    let columns = user
        .columns()
        .with_related(address.columns())
        .with_related(area.columns());
    (columns, derived)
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

#[test]
fn n6_annotation_script_where_if_binds_username_only() {
    let java =
        read("mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/mapper/UserMapper.java");
    let stmt = annotation::parse_annotations(&java)
        .into_iter()
        .find(|s| s.method_name.as_deref() == Some("selectByAnnotationScript"))
        .expect("selectByAnnotationScript 未解析到");
    let out = annotation::render_annotated(&stmt, &json!({"username": "ad", "status": null}));
    assert_eq!(
        out.confidence,
        xml::Confidence::Exact,
        "{}",
        out.reason_lines().join("\n")
    );
    // <where> 剥掉首个 AND；status = null 的 <if> 不进 SQL。
    let sql = compact(&out.sql);
    assert!(sql.contains("WHERE username = ?"), "SQL: {sql}");
    assert!(!sql.contains("status"), "status 分支不应出现: {sql}");
    assert_eq!(out.params, vec![json!("ad")]);
    let bound = core::params::bind(&out.sql, &out.params, mysql());
    assert!(!bound.sql.contains('?'), "bind 后不留占位符: {}", bound.sql);
    assert!(bound.sql.contains("username = 'ad'"), "SQL: {}", bound.sql);
}

#[test]
fn n7_annotation_script_foreach_expands_ids() {
    let java =
        read("mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/mapper/UserMapper.java");
    let stmt = annotation::parse_annotations(&java)
        .into_iter()
        .find(|s| s.method_name.as_deref() == Some("selectByAnnotationForeach"))
        .expect("selectByAnnotationForeach 未解析到");
    let out = annotation::render_annotated(&stmt, &json!({"ids": [1, 2]}));
    assert_eq!(out.confidence, xml::Confidence::Exact);
    // 渲染器保留 `( ? , ? )` 的空白；compact 后仍是可断言的片段。
    assert!(
        compact(&out.sql).contains("WHERE id IN ( ? , ? )"),
        "SQL: {}",
        out.sql
    );
    assert_eq!(out.params, vec![json!(1), json!(2)]);
    let bound = core::params::bind(&out.sql, &out.params, mysql());
    assert!(!bound.sql.contains('?'), "bind 后不留占位符: {}", bound.sql);
    assert!(
        compact(&bound.sql).contains("id IN ( 1 , 2 )"),
        "SQL: {}",
        bound.sql
    );
}

/// `@SelectProvider` 在 core::annotation 层 out of scope：由 indexer 识别，
/// 注解预览侧只能给出 unresolved（这里按真实读数钉 method/required 两个 key）。
#[test]
fn n8_provider_annotation_is_indexed_not_rendered_by_annotation_core() {
    let java =
        read("mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/mapper/UserMapper.java");
    let statements = annotation::parse_annotations(&java);
    assert!(
        !statements
            .iter()
            .any(|s| s.method_name.as_deref() == Some("selectByProviderId")),
        "parse_annotations 不该收 @SelectProvider"
    );

    let facts = indexer::index_java("UserMapper.java", &java);
    let method = facts
        .methods
        .iter()
        .find(|m| m.name.name == "selectByProviderId")
        .expect("indexer 未识别 selectByProviderId");
    let provider = method
        .provider
        .as_ref()
        .expect("indexer 的 JavaMethod.provider 应有值");
    assert_eq!(
        provider.provider_type.as_ref().map(|n| n.name.as_str()),
        Some("cn.song.mybatisplusdemo.common.UserSqlProvider")
    );
    assert_eq!(
        provider.method.as_ref().map(|n| n.name.as_str()),
        Some("selectById")
    );
    assert!(
        method.sql.is_empty(),
        "provider 不是可渲染的字符串字面量 SQL"
    );

    let err = sources::annotation_pick(&java, &statements, Some("selectByProviderId"), None, "<t>")
        .expect_err("按方法名挑选应 unresolved");
    assert_eq!(err.confidence, xml::Confidence::Unresolved);
    assert_eq!(err.sql, "");
    assert!(
        err.message_keys
            .iter()
            .any(|k| k == sources::KEY_ANNOTATION_METHOD_NOT_FOUND),
        "keys: {:?}",
        err.message_keys
    );
    let caret = java
        .find("selectByProviderId")
        .unwrap_or_else(|| panic!("找不到 selectByProviderId 声明"));
    let caret_err = sources::annotation_pick(&java, &statements, None, Some(caret), "<t>")
        .expect_err("按 caret 挑选应 unresolved");
    assert!(
        caret_err
            .message_keys
            .iter()
            .any(|k| k == sources::KEY_ANNOTATION_METHOD_REQUIRED),
        "keys: {:?}",
        caret_err.message_keys
    );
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
fn n11_wrapper_update_renders_whole_update_with_version_injected() {
    // C-61 (lane L-B): a plain LambdaUpdateWrapper carrying `set` calls names
    // the whole statement — `UPDATE … SET … WHERE …`, the shape MP's `Update`
    // injection builds — instead of only the condition fragment. The SET list
    // carries no table alias (the statement declares none), so `setIncrBy` /
    // `setDecrBy` drop their `t.` qualifier: `age = age + 1`, not
    // `t.age = t.age + 1`, which would be invalid SQL. The optimistic lock's
    // `version = version + 1` still trails the SET list.
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public int updateIncrDecr");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    for frag in [
        "UPDATE `user` SET",
        "age = age + 1",
        "dept_id = dept_id - 1",
        "version = version + 1",
        "WHERE dept_id = ? AND version = ?",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}\nkeys: {:?}",
            out.output.sql,
            out.output.message_keys
        );
    }
    assert!(
        !out.output.sql.contains("t.age = t.age"),
        "no alias on an aliased-less UPDATE: {}",
        out.output.sql
    );
    assert_eq!(out.output.confidence, xml::Confidence::Partial);
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.param_value"),
        "keys: {:?}",
        out.output.message_keys
    );
    assert!(
        !out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.update_fragment_only"),
        "the statement is complete now: {:?}",
        out.output.message_keys
    );
}

#[test]
fn n14_mpj_join_kinds_and_aliases_from_real_service() {
    let java = read(
        "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/service/impl/MpjFullCoverageServiceImpl.java",
    );
    let chains = chains_of_multi(&java, "public List<UserDTO> joinKindsAndOverloads");
    assert_eq!(chains.len(), 2, "方法内应有两条真实链");
    let (columns, derived) = mpj_projection();

    // 第一条链：innerJoin / rightJoin，默认别名 t / t1 / t2（C-47，L-B：
    // MPJ 的类联表默认别名按序 t1/t2/…，不再是类名首字母小写的 addressDO/areaDO）。
    let out = sources::wrapper_render_detailed(&chains[0], &columns, derived, mysql());
    for frag in [
        "FROM \"user\" t",
        "INNER JOIN user_address t1 ON t1.user_id = t.id",
        "RIGHT JOIN area t2 ON t2.id = t1.area_id",
        "t1.tel",
        "t2.id = t1.area_id",
        "WHERE t.sex = 1",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}\nkeys: {:?}",
            out.output.sql,
            out.output.message_keys
        );
    }
    // 真实读数：UserDO 的字段没写 @TableField，派生列命名使 exact 降为 partial。
    assert_eq!(out.output.confidence, xml::Confidence::Partial);
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.column.derived"),
        "keys: {:?}",
        out.output.message_keys
    );
    assert!(out.params.is_empty(), "常量条件应全部内联");

    // 第二条链：别名重载（addr / a），真实调用里的 rightAlias 形态。
    let overloaded = sources::wrapper_render_detailed(&chains[1], &columns, derived, mysql());
    for frag in [
        "LEFT JOIN user_address addr",
        "RIGHT JOIN area a",
        "addr.tel",
        "WHERE t.id = 1",
    ] {
        assert!(
            overloaded.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            overloaded.output.sql
        );
    }
}

#[test]
fn n15_mpj_subquery_shapes_in_not_in_exists_and_is_not_null() {
    let java = read(
        "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/service/impl/MpjFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public List<UserDTO> subqueryConditions");
    let (columns, derived) = mpj_projection();
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    // 真实读数：IN / NOT IN / EXISTS 三条子查询都出；末尾是 IS NOT NULL（夹具里没有 IS NULL 子查询）。
    for frag in [
        "t.id IN (SELECT user_id FROM user_address WHERE status = 1)",
        "t.id NOT IN (SELECT id FROM area WHERE city = '杭州')",
        "EXISTS (SELECT id FROM area WHERE province = '浙江省')",
        "t.head_img IS NOT NULL",
        "ORDER BY t.id DESC",
    ] {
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
            .any(|k| k == sources::KEY_COLUMN_DERIVED),
        "keys: {:?}",
        out.output.message_keys
    );
    assert!(out.params.is_empty(), "常量条件应全部内联");
    assert!(out.chain.unsupported.is_empty(), "无未知方法");
}

#[test]
fn n16_real_ibatis2_mapper_matches_corpus_shape() {
    let xml = read("ibatis2-demo/src/main/resources/sqlmap/User.xml");
    let model = core::ibatis::parse(&xml).expect("User.xml 解析失败");
    assert_eq!(model.namespace.as_deref(), Some("User"));
    assert!(model.issues.is_empty(), "issues: {:?}", model.issues);

    let by_id = core::ibatis::render(&xml, "selectById", &json!({"id": 7}));
    assert_eq!(by_id.confidence, xml::Confidence::Exact, "{}", by_id.sql);
    assert!(by_id.sql.contains("ID = ?"), "SQL: {}", by_id.sql);
    assert_eq!(by_id.params, vec![json!(7)]);
    assert!(by_id.message_keys.is_empty(), "{:?}", by_id.message_keys);

    let conditions = core::ibatis::render(
        &xml,
        "selectByCondition",
        &json!({"id": 7, "username": "ad", "status": 1, "age": 20}),
    );
    assert_eq!(conditions.confidence, xml::Confidence::Exact);
    for frag in [
        "ID = ?",
        "USER_NAME LIKE '%ad%'",
        "STATUS = ?",
        "AGE > ?",
        "ORDER BY ID",
    ] {
        assert!(
            conditions.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}",
            conditions.sql
        );
    }
    assert_eq!(conditions.params, vec![json!(7), json!(1), json!(20)]);

    let iterate =
        core::ibatis::render(&xml, "selectByIterate", &json!({"ids": ["X1", "X2", "X3"]}));
    assert_eq!(iterate.confidence, xml::Confidence::Exact);
    assert!(iterate.sql.contains("ID = ?"), "SQL: {}", iterate.sql);
    assert_eq!(iterate.sql.matches('?').count(), 3, "SQL: {}", iterate.sql);
    assert_eq!(iterate.params, vec![json!("X1"), json!("X2"), json!("X3")]);

    let included = core::ibatis::render(&xml, "selectByInclude", &json!({"status": 1}));
    assert!(
        included.sql.contains("AND AGE >= 18"),
        "SQL: {}",
        included.sql
    );
    assert_eq!(included.params, vec![json!(1)]);

    // 语料同口径：prepend 原文拼接、不补空格；真夹具特意保留了粘连形态。
    let no_space = core::ibatis::render(
        &xml,
        "selectPrependNoSpace",
        &json!({"id": 7, "username": "ad"}),
    );
    assert_eq!(no_space.confidence, xml::Confidence::Exact);
    assert!(
        no_space.sql.contains("ANDUSER_NAME = ?"),
        "SQL: {}",
        no_space.sql
    );

    // 真夹具没有未知标签；从真语句注入 <foo>，核对语料的「保留内容 + 告警」口径。
    let injected = xml.replace("WHERE ID = #id#", "WHERE <foo>ID = #id#</foo>");
    assert_ne!(injected, xml, "夹具结构变了：selectById 的 WHERE 找不到");
    let degraded = core::ibatis::render(&injected, "selectById", &json!({"id": 7}));
    assert_eq!(degraded.confidence, xml::Confidence::Partial);
    assert!(degraded.sql.contains("ID = ?"), "SQL: {}", degraded.sql);
    assert_eq!(degraded.params, vec![json!(7)]);
    assert!(
        degraded
            .message_keys
            .iter()
            .any(|k| k == core::ibatis::KEY_UNKNOWN_TAG),
        "keys: {:?}",
        degraded.message_keys
    );
}

#[test]
fn n18_check_sql_flags_only_first_unbounded_update() {
    let sql = read("mybatis-plus-demo/src/main/resources/db/demo-check-sql.sql");
    let out = core::perf::check(&sql, "mysql");
    assert_eq!(out.statements.len(), 2, "statements: {:#?}", out.statements);
    assert!(out.is_multi_statement());
    assert_eq!(out.keyword, "UPDATE");
    assert!(out.unbounded_write);
    assert_eq!(out.unbounded_statements, vec![1]);
    assert!(!out.destructive, "文件里没有 DROP / TRUNCATE");

    let first = &out.statements[0];
    assert_eq!(first.index, 1);
    assert_eq!(first.keyword, "UPDATE");
    assert!(
        first.sql.contains("UPDATE user SET status = 0"),
        "SQL: {}",
        first.sql
    );
    assert!(
        first
            .findings
            .iter()
            .any(|f| f.rule_id == "missing_where" && f.message_key == "perf.missing_where"),
        "findings: {:?}",
        first.findings
    );

    let second = &out.statements[1];
    assert_eq!(second.index, 2);
    assert_eq!(second.keyword, "SELECT");
    assert!(
        second.sql.contains("FROM user WHERE status = 1"),
        "SQL: {}",
        second.sql
    );
    assert!(
        !second.findings.iter().any(|f| f.rule_id == "missing_where"),
        "第 2 条有 WHERE，不应报 missing_where: {:?}",
        second.findings
    );

    let missing = out
        .findings
        .iter()
        .find(|f| f.rule_id == "missing_where")
        .expect("missing_where 汇总缺失");
    assert_eq!(missing.message_key, "perf.missing_where");
    assert_eq!(missing.count, 1);
    assert_eq!(missing.statements, vec![1]);
}

/// 校准探针（N14）：`cargo test --test demo_e2e probe_mpj_join -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints MPJ join SQL, asserts nothing"]
fn probe_mpj_join() {
    let java = read(
        "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/service/impl/MpjFullCoverageServiceImpl.java",
    );
    let sig = "public List<UserDTO> joinKindsAndOverloads";
    let at = java.find(sig).expect("签名缺失");
    println!(
        "=== method_chain_at(signature): {:?}",
        sources::method_chain_at(&java, at + sig.len() / 2)
    );
    println!(
        "=== method_span_at: {:?}",
        sources::method_span_at(&java, at)
    );
    let span = sources::method_span_at(&java, at).expect("方法体缺失");
    for root in sources::wrapper_chain_starts(&java)
        .into_iter()
        .filter(|r| *r >= span.0 && *r < span.1)
    {
        println!(
            "=== chain root {root}: {:?}",
            sources::wrapper_chain_at(&java, root)
        );
    }

    let user_model = entity::parse_entity_chain(
        "UserDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/UserDO.java",
        )],
    );
    let address_model = entity::parse_entity_chain(
        "AddressDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/AddressDO.java",
        )],
    );
    let area_model = entity::parse_entity_chain(
        "AreaDO",
        &[&read(
            "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/entity/AreaDO.java",
        )],
    );
    let derived = !user_model.fully_declared();
    let columns = user_model
        .columns()
        .with_related(address_model.columns())
        .with_related(area_model.columns());
    println!(
        "=== projections: user table={} derived={} related={:?}",
        columns.table,
        derived,
        columns
            .related
            .iter()
            .map(|c| (c.class_name.as_str(), c.table.as_str()))
            .collect::<Vec<_>>()
    );
    for root in sources::wrapper_chain_starts(&java)
        .into_iter()
        .filter(|r| *r >= span.0 && *r < span.1)
    {
        let chain = sources::wrapper_chain_at(&java, root).expect("链定位失败");
        let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
        println!(
            "=== MPJ chain @ {root}\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nunsupported: {:?}\n",
            out.output.sql,
            out.output.confidence,
            out.output.message_keys,
            out.params,
            out.chain.unsupported
        );
    }
}

/// 校准探针（N16）：`cargo test --test demo_e2e probe_ibatis -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints iBatis 2 SQL, asserts nothing"]
fn probe_ibatis() {
    let xml = read("ibatis2-demo/src/main/resources/sqlmap/User.xml");
    let model = core::ibatis::parse(&xml).expect("iBatis sqlMap 解析失败");
    println!(
        "=== namespace: {:?}; statement ids: {:?}; model issues: {:?}",
        model.namespace,
        model.statements.keys().collect::<Vec<_>>(),
        model.issues
    );
    for (id, params) in [
        ("selectAll", json!({})),
        ("selectById", json!({"id": 7})),
        ("selectByInclude", json!({"status": 1})),
        ("selectAdvancedSyntax", json!({"id": 7})),
        ("selectOrderBy", json!({"orderColumn": "ID"})),
        ("selectEscapes", json!({})),
        (
            "selectByCondition",
            json!({"id": 7, "username": "ad", "status": 1, "age": 20}),
        ),
        ("selectByIterate", json!({"ids": ["X1", "X2", "X3"]})),
        ("selectPrependNoSpace", json!({"id": 7, "username": "ad"})),
        ("insertUser", json!({"id": 7, "username": "u", "age": 18})),
        ("updateUser", json!({"id": 7, "username": "u"})),
        ("deleteUser", json!({"value": 7})),
    ] {
        let out = core::ibatis::render(&xml, id, &params);
        println!(
            "=== {id} {params}\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nnotes: {:?}\n",
            out.sql,
            out.confidence,
            out.message_keys,
            out.params,
            out.reason_lines()
        );
    }
    let other = read("ibatis2-demo/src/main/resources/sqlmap/AccountType.xml");
    let out = core::ibatis::render(
        &other,
        "qAccountTypeByAccountType",
        &json!({"accountType": "A"}),
    );
    println!(
        "=== AccountType qAccountTypeByAccountType\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\n",
        out.sql, out.confidence, out.message_keys, out.params
    );
    // 真实 User.xml 没有未知标签；从真实语句注入一个，核对语料的降级告警口径。
    let injected = xml.replace("WHERE ID = #id#", "WHERE <foo>ID = #id#</foo>");
    let out = core::ibatis::render(&injected, "selectById", &json!({"id": 7}));
    println!(
        "=== selectById + injected <foo>\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nnotes: {:?}\n",
        out.sql,
        out.confidence,
        out.message_keys,
        out.params,
        out.reason_lines()
    );
}

/// 校准探针（N18）：`cargo test --test demo_e2e probe_check_sql -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints check-sql SQL, asserts nothing"]
fn probe_check_sql() {
    let sql = read("mybatis-plus-demo/src/main/resources/db/demo-check-sql.sql");
    let out = core::perf::check(&sql, "mysql");
    println!("=== input: {sql}");
    println!(
        "=== class: {:?} keyword: {} multi: {} unbounded: {:?} destructive: {:?}",
        out.class,
        out.keyword,
        out.is_multi_statement(),
        out.unbounded_statements,
        out.destructive_statements
    );
    for stmt in &out.statements {
        println!(
            "=== statement #{} class={:?} keyword={} sql={:?}",
            stmt.index, stmt.class, stmt.keyword, stmt.sql
        );
        for finding in &stmt.findings {
            println!(
                "  finding: id={} key={} severity={:?} detail={}",
                finding.rule_id, finding.message_key, finding.severity, finding.detail
            );
        }
    }
    for f in &out.findings {
        println!(
            "=== summary: id={} key={} count={} statements={:?} detail={}",
            f.rule_id, f.message_key, f.count, f.statements, f.detail
        );
    }
}

#[test]
fn n17_real_log_parses_nine_entries() {
    // 本仓内置（demo 仓 `*.log` 被 gitignore，CI checkout 拿不到）：见 `read_local`。
    let text = read_local("panel-acceptance-20261205.log");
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

/// Wrapper 补例：`listBySqlFragmentExt` 的 geSql/ltSql 被链提取处的注释截断，
/// 只稳定出 `status = (1)`；这里选 `updateByFullConditions`，断言它的 WHERE 语。
///
/// C-61（lane L-B）：普通 UpdateWrapper 带 `set` 族就出完整 UPDATE 骨架——
/// `UPDATE … SET … WHERE …`，与 MP 的 `Update` 注入一致；`set` 的常量值内联
/// （`status = 2` / `remark = 'batch-updated'`），`setSql` 原样（`update_time = now()`），
/// 乐观锁的 `version = version + 1` 排在 SET 末尾。运行时值仍走 `?` 并
/// 记 `wrapper.param_value`。
#[test]
fn wrapper_extra_update_by_full_conditions_renders_the_whole_update() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let chain = chain_of(&java, "public int updateByFullConditions");
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    for frag in [
        "UPDATE `user` SET",
        "status = 2",
        "remark = 'batch-updated'",
        "update_time = now()",
        "version = version + 1",
        "role_id IN (?)",
        "dept_id NOT IN (99)",
        "age BETWEEN 18 AND 65",
        "id NOT BETWEEN 1000 AND 2000",
        "email IS NOT NULL",
        "email LIKE ?",
        "deleted = 0",
        "version = ?",
        "WHERE role_id IN (?)",
    ] {
        assert!(
            out.output.sql.contains(frag),
            "缺片段 {frag:?}\nSQL: {}\nkeys: {:?}",
            out.output.sql,
            out.output.message_keys
        );
    }
    assert!(
        !out.output.sql.contains("t.status"),
        "the plain UPDATE declares no alias, so no t. prefix: {}",
        out.output.sql
    );
    assert_eq!(out.output.confidence, xml::Confidence::Partial);
    assert!(
        out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.param_value"),
        "缺 key wrapper.param_value: {:?}",
        out.output.message_keys
    );
    assert!(
        !out.output
            .message_keys
            .iter()
            .any(|k| k == "wrapper.update_fragment_only"),
        "the statement is complete: {:?}",
        out.output.message_keys
    );
    for name in ["roleIds", "emailSuffix", "version"] {
        assert!(
            out.params.iter().any(|p| p == name),
            "缺参数名 {name:?}: {:?}",
            out.params
        );
    }
}

/// 校准探针（N6/N7/N8）：`cargo test --test demo_e2e probe_annotation_script_foreach_provider -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints annotation script/foreach/provider readings, asserts nothing"]
fn probe_annotation_script_foreach_provider() {
    let java =
        read("mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/mapper/UserMapper.java");
    let statements = annotation::parse_annotations(&java);
    println!(
        "=== parse_annotations methods: {:?}",
        statements
            .iter()
            .map(|s| s.method_name.as_deref().unwrap_or("<none>"))
            .collect::<Vec<_>>()
    );
    for (name, params) in [
        (
            "selectByAnnotationScript",
            json!({"username": "ad", "status": null}),
        ),
        ("selectByAnnotationForeach", json!({"ids": [1, 2]})),
    ] {
        let stmt = statements
            .iter()
            .find(|s| s.method_name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name} 未解析到"));
        let out = annotation::render_annotated(stmt, &params);
        println!(
            "=== {name} params={params}\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nnotes: {:?}\n",
            out.sql,
            out.confidence,
            out.message_keys,
            out.params,
            out.reason_lines()
        );
    }

    let provider_parsed = statements
        .iter()
        .any(|s| s.method_name.as_deref() == Some("selectByProviderId"));
    println!("=== selectByProviderId in parse_annotations: {provider_parsed}");
    let facts = indexer::index_java("UserMapper.java", &java);
    let indexed = facts
        .methods
        .iter()
        .find(|m| m.name.name == "selectByProviderId")
        .unwrap_or_else(|| panic!("indexer 没有 selectByProviderId"));
    println!(
        "=== indexer provider: {:?}\n=== indexer method.sql: {:?}",
        indexed.provider, indexed.sql
    );

    let caret = java
        .find("selectByProviderId")
        .unwrap_or_else(|| panic!("找不到 selectByProviderId 方法声明"));
    for (label, method, at) in [
        ("by method", Some("selectByProviderId"), None),
        ("by caret", None, Some(caret)),
    ] {
        match sources::annotation_pick(&java, &statements, method, at, "<t>") {
            Ok(stmt) => println!(
                "=== annotation_pick {label}: Ok {:?}",
                stmt.method_name.as_deref()
            ),
            Err(out) => println!(
                "=== annotation_pick {label}: Err confidence={:?} keys={:?} sql={:?} notes={:?}",
                out.confidence,
                out.message_keys,
                out.sql,
                out.reason_lines()
            ),
        }
    }
}

/// 校准探针（N15）：`cargo test --test demo_e2e probe_mpj_subquery -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints MPJ subquery SQL, asserts nothing"]
fn probe_mpj_subquery() {
    let java = read(
        "mybatis-plus-join-demo/src/main/java/cn/song/mpjdemo/service/impl/MpjFullCoverageServiceImpl.java",
    );
    let sig = "public List<UserDTO> subqueryConditions";
    let at = java.find(sig).unwrap_or_else(|| panic!("签名缺失: {sig}"));
    println!(
        "=== method_chain_at: {:?}",
        sources::method_chain_at(&java, at + sig.len() / 2)
    );
    let span = sources::method_span_at(&java, at).unwrap_or_else(|| panic!("方法体缺失: {sig}"));
    for root in sources::wrapper_chain_starts(&java)
        .into_iter()
        .filter(|r| *r >= span.0 && *r < span.1)
    {
        println!(
            "=== chain root {root}: {:?}",
            sources::wrapper_chain_at(&java, root)
        );
    }
    let chain = sources::method_chain_at(&java, at + sig.len() / 2).unwrap_or_else(|| {
        let root = sources::wrapper_chain_starts(&java)
            .into_iter()
            .find(|r| *r >= span.0 && *r < span.1)
            .unwrap_or_else(|| panic!("{sig} 内没有链根"));
        sources::wrapper_chain_at(&java, root).unwrap_or_else(|| panic!("链根 {root} 定位失败"))
    });
    let (columns, derived) = mpj_projection();
    let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
    println!(
        "=== {sig}\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nunsupported: {:?}\nnotes: {:?}\n",
        out.output.sql,
        out.output.confidence,
        out.output.message_keys,
        out.params,
        out.chain.unsupported,
        out.output.reason_lines()
    );
}

/// 校准探针（Wrapper 补例）：`cargo test --test demo_e2e probe_wrapper_fragment_and_full_conditions -- --nocapture --ignored`
#[test]
#[ignore = "probe: prints extra wrapper SQL, asserts nothing"]
fn probe_wrapper_fragment_and_full_conditions() {
    let java = read(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/service/impl/WrapperFullCoverageServiceImpl.java",
    );
    let (columns, derived) = entity_columns(
        "mybatis-plus-demo/src/main/java/cn/song/mybatisplusdemo/entity/User.java",
        "User",
    );
    for sig in [
        "public List<User> listBySqlFragmentExt",
        "public int updateByFullConditions",
    ] {
        let chain = chain_of(&java, sig);
        println!("=== {sig} chain: {chain}");
        let out = sources::wrapper_render_detailed(&chain, &columns, derived, mysql());
        println!(
            "=== {sig} render\n{}\nconfidence: {:?}\nkeys: {:?}\nparams: {:?}\nunsupported: {:?}\nnotes: {:?}\n",
            out.output.sql,
            out.output.confidence,
            out.output.message_keys,
            out.params,
            out.chain.unsupported,
            out.output.reason_lines()
        );
    }
}
