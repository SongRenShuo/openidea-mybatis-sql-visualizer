//! `<resultMap>` index (C-58).
//!
//! The mapper XML of a real project is where the column-to-property knowledge
//! lives: `<resultMap id="BaseResultMap" type="com.x.User">` lists `<id
//! column="id" property="id"/>` and `<result column="created_at"
//! property="createdAt"/>`. Nothing else in the plugin knows that `created_at`
//! belongs to `createdAt` — the entity side reads annotations, and the two
//! disagree whenever the mapper is the authority.
//!
//! This module reads that one fact out of a parsed mapper document: per
//! `<resultMap>`, the `column` ↔ `property` pairs, which of them is the primary
//! key (`<id>` rather than `<result>`), the mapped `type`, and the `extends`
//! parent so a caller can walk an inheritance chain.
//!
//! Deliberately **not** here (the plan's "先只做" boundary): `<parameterMap>`,
//! `<cache>` / `<cache-ref>`, `<constructor>`'s `<idArg>` / `<arg>` (they have a
//! `column` but no `property`), and `<association>` / `<collection>`'s nested
//! mappings. A nested mapping's `property` is relative to *another* type, so
//! folding it in under a dotted name would be a guess about that type; a caller
//! that wants it can walk the element itself.

use super::xmltree::Element;

/// One `<id>` / `<result>` row of a `<resultMap>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultMapColumn {
    /// The `column` attribute, verbatim (a `<result>` may also carry a
    /// comma-separated list in the composite-key form; it is left as written).
    pub column: String,
    /// The `property` attribute, verbatim.
    pub property: String,
    /// True for `<id>` — the mapping that marks the primary key.
    pub is_id: bool,
}

/// One `<resultMap>` of a mapper document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultMap {
    /// The `id` attribute, as written (`BaseResultMap`).
    pub id: String,
    /// The `<mapper namespace>` of the document it was read from, so a
    /// `namespace.id` reference can be resolved against it.
    pub namespace: Option<String>,
    /// The `type` attribute, as written: a class name, alias or FQCN.
    pub type_name: Option<String>,
    /// The `extends` attribute: the `id` of the map this one builds on.
    pub extends: Option<String>,
    /// The `<id>` / `<result>` rows, in document order.
    pub columns: Vec<ResultMapColumn>,
}

impl ResultMap {
    /// The column a property is read from, when this map declares it.
    ///
    /// The first match wins: a map that maps two columns onto one property is
    /// already odd, and the one written first is what MyBatis applies first.
    pub fn column_for_property(&self, property: &str) -> Option<&str> {
        self.columns
            .iter()
            .find(|row| row.property == property)
            .map(|row| row.column.as_str())
    }

    /// The property a column is written to, when this map declares it.
    pub fn property_for_column(&self, column: &str) -> Option<&str> {
        self.columns
            .iter()
            .find(|row| row.column == column)
            .map(|row| row.property.as_str())
    }

    /// The primary-key columns this map declares with `<id>`.
    pub fn id_columns(&self) -> Vec<&str> {
        self.columns
            .iter()
            .filter(|row| row.is_id)
            .map(|row| row.column.as_str())
            .collect()
    }
}

/// Every `<resultMap>` of one mapper document, in document order.
///
/// A `<resultMap>` without an `id` is skipped: MyBatis rejects the file, and an
/// entry no `resultMap="…"` can name is of no use to a lookup.
pub fn collect_result_maps(root: &Element) -> Vec<ResultMap> {
    let namespace = non_empty(root.attr_or_empty("namespace"));
    root.child_elements()
        .filter(|child| child.name == "resultMap")
        .filter_map(|element| result_map_of(element, namespace.as_deref()))
        .collect()
}

/// The `<resultMap>` a `resultMap="…"` attribute names.
///
/// A bare id looks in the maps it is given; a `namespace.id` reference only
/// matches a map of that namespace (MyBatis resolves a dotted reference through
/// the namespace, so `other.M` must not silently become this file's `M`).
pub fn find_result_map<'a>(maps: &'a [ResultMap], id: &str) -> Option<&'a ResultMap> {
    match id.split_once('.') {
        None => maps.iter().find(|map| map.id == id),
        Some((namespace, bare)) => maps
            .iter()
            .find(|map| map.id == bare && map.namespace.as_deref() == Some(namespace)),
    }
}

fn result_map_of(element: &Element, namespace: Option<&str>) -> Option<ResultMap> {
    let id = element.attr_or_empty("id").trim();
    if id.is_empty() {
        return None;
    }
    Some(ResultMap {
        id: id.to_string(),
        namespace: namespace.map(str::to_string),
        type_name: non_empty(element.attr_or_empty("type")),
        extends: non_empty(element.attr_or_empty("extends")),
        columns: element
            .child_elements()
            .filter(|child| matches!(child.name.as_str(), "id" | "result"))
            .filter_map(result_map_column)
            .collect(),
    })
}

fn result_map_column(element: &Element) -> Option<ResultMapColumn> {
    let column = element.attr_or_empty("column").trim();
    let property = element.attr_or_empty("property").trim();
    // A row missing either half says nothing a lookup can use — MyBatis'
    // `ResultMapping` needs both, and `<result>` also carries the
    // `javaType`-only and `typeHandler`-only forms.
    if column.is_empty() || property.is_empty() {
        return None;
    }
    Some(ResultMapColumn {
        column: column.to_string(),
        property: property.to_string(),
        is_id: element.name == "id",
    })
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::xml::xmltree::parse_document;

    fn maps(xml: &str) -> Vec<ResultMap> {
        collect_result_maps(&parse_document(xml).unwrap())
    }

    #[test]
    fn a_result_map_yields_its_id_column_property_rows() {
        let found = maps(
            "<mapper namespace=\"n\">\
             <resultMap id=\"BaseResultMap\" type=\"com.x.User\">\
               <id column=\"id\" property=\"id\"/>\
               <result column=\"created_at\" property=\"createdAt\"/>\
               <result column=\"nick_name\" property=\"nickName\"/>\
             </resultMap></mapper>",
        );
        assert_eq!(found.len(), 1);
        let map = &found[0];
        assert_eq!(map.id, "BaseResultMap");
        assert_eq!(map.type_name.as_deref(), Some("com.x.User"));
        assert_eq!(map.extends, None);
        assert_eq!(map.columns.len(), 3);
        assert_eq!(map.columns[0].column, "id");
        assert_eq!(map.columns[0].property, "id");
        assert!(map.columns[0].is_id);
        assert!(!map.columns[1].is_id);
        assert_eq!(map.id_columns(), vec!["id"]);
        // The two lookups column completion and property resolution need.
        assert_eq!(map.column_for_property("createdAt"), Some("created_at"));
        assert_eq!(map.property_for_column("created_at"), Some("createdAt"));
        assert_eq!(map.column_for_property("absent"), None);
    }

    #[test]
    fn extends_is_kept_so_a_caller_can_walk_the_chain() {
        let found = maps(
            "<mapper namespace=\"n\">\
             <resultMap id=\"Base\" type=\"com.x.Base\"><id column=\"id\" property=\"id\"/></resultMap>\
             <resultMap id=\"Ext\" type=\"com.x.User\" extends=\"Base\">\
               <result column=\"name\" property=\"name\"/>\
             </resultMap></mapper>",
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].extends.as_deref(), Some("Base"));
        // `Ext` declares only its own rows; the parent's are the caller's to
        // resolve through `extends`, not this map's to duplicate.
        assert_eq!(found[1].columns.len(), 1);
        assert_eq!(found[0].column_for_property("id"), Some("id"));
    }

    #[test]
    fn rows_without_both_halves_are_dropped_and_nesting_is_out_of_scope() {
        // A `<result>` with only `javaType` (the enum-handler form) has nothing
        // to look up; an `<association>`'s rows belong to another type.
        let found = maps(
            "<mapper namespace=\"n\">\
             <resultMap id=\"M\" type=\"com.x.User\">\
               <result javaType=\"com.x.Status\"/>\
               <result column=\"name\"/>\
               <association property=\"dept\" javaType=\"com.x.Dept\">\
                 <id column=\"dept_id\" property=\"id\"/>\
               </association>\
               <result column=\"age\" property=\"age\"/>\
             </resultMap></mapper>",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].columns.len(), 1);
        assert_eq!(found[0].columns[0].column, "age");
    }

    #[test]
    fn a_result_map_without_an_id_is_skipped() {
        let found = maps(
            "<mapper namespace=\"n\"><resultMap type=\"com.x.User\">\
             <id column=\"id\" property=\"id\"/></resultMap></mapper>",
        );
        assert!(found.is_empty());
    }

    #[test]
    fn a_result_map_reference_resolves_bare_or_qualified() {
        let found = maps(
            "<mapper namespace=\"n\"><resultMap id=\"M\" type=\"com.x.User\">\
             <result column=\"a_b\" property=\"aB\"/></resultMap></mapper>",
        );
        assert_eq!(
            find_result_map(&found, "M").map(|m| m.id.as_str()),
            Some("M")
        );
        assert_eq!(
            find_result_map(&found, "n.M").map(|m| m.id.as_str()),
            Some("M")
        );
        // A dotted reference is resolved through its namespace: another
        // namespace's `M` is not this file's `M`.
        assert_eq!(find_result_map(&found, "other.M"), None);
        assert_eq!(find_result_map(&found, "absent"), None);
    }
}
