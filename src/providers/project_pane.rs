//! The `SQL Visualizer` pane in the Project tool window (API 1.21).
//!
//! ## What a pane can and cannot be
//!
//! `[[contributes.projectViewPanes]]` is *not* a second tree the plugin draws.
//! It is a **projection** of the native one: while the pane is active the IDE
//! calls [`ProjectViewProvider::modify_children`] for each loaded directory with
//! that directory's own children, and the plugin may only
//!
//! - keep a native child where it is ([`ProjectionKind::ExistingNode`] — its
//!   file icon, Git status, children and file actions all survive), or
//! - put the native children under a virtual folder it names
//!   ([`ProjectionKind::VirtualFolder`]).
//!
//! It cannot invent a file node, so "list the mapper interface and its XML
//! *statement* rows" is not something this API can render: a statement is not a
//! file, and the plugin's own rows would have no node to be. What it *can* do —
//! and what this module does — is gather the MyBatis files of each directory
//! into one folder, so a user who thinks "where are the mappers here?" sees them
//! in one place instead of scrolling past everything else.
//!
//! That is the minimal usable form the plan asked for; a full tree of mapper ↔
//! statement nodes would need a plugin-owned tree (`[[contributes.views]]`'s
//! `tree`), which is a different surface and a different lane.
//!
//! ## What counts as MyBatis
//!
//! - **XML**: the file declares a `<mapper namespace>`, which is exactly what the
//!   statement index records — a `pom.xml`, a log config or a Spring bean file
//!   in the same folder is not one. The index is fed by the host's document feed
//!   *and* by the project-tree warm-up
//!   ([`crate::indexer::tree`]), so expanding a folder fills it in before the
//!   pane is next painted.
//! - **Java**: the name ends in `Mapper` or `Dao`, the same rule the Java index
//!   uses to keep a mapper interface past its byte cap. It needs no index, so a
//!   mapper interface is grouped even before the host has fed it.
//!
//! ## Cost
//!
//! The IDE paints this pane on the UI's own budget and the host has logged
//! `timed out after 500ms` for providers over it, so `modify_children` does no
//! I/O, no host call and no project-wide scan: one set lookup per XML child and
//! one suffix test per Java child, both over the directory's own child list.
//! Nothing is logged per call — a line per directory would flood the log the
//! first time a big project is expanded.

use openidea_plugin::Invocation;
use openidea_plugin::project_view::{
    NativeNode, NodeKind, ProjectViewProvider, ProjectionKind, ProjectionNode,
};

/// The `[[contributes.projectViewPanes]]` id, matching `plugin.toml`.
pub const PANE_ID: &str = "sqlv-mybatis";

/// The one virtual folder this pane creates in every directory that has MyBatis
/// files. It is scoped to the pane and the native parent, so the same id is safe
/// in every directory and keeps each folder's expanded state across refreshes.
pub const FOLDER_ID: &str = "mybatis";

/// The folder's label. No count in it: the IDE re-paints while files arrive, and
/// a label that changes would collapse the folder's remembered state.
pub const FOLDER_LABEL: &str = "MyBatis";

impl ProjectViewProvider for crate::Main {
    /// Gathers one directory's MyBatis files under [`FOLDER_ID`]; everything
    /// else keeps its native order below it.
    ///
    /// `None` (leave the directory untouched) when it holds no MyBatis file,
    /// which is the common case and costs one pass over the children.
    fn modify_children(
        &mut self,
        view_id: &str,
        parent: &NativeNode,
        children: &[NativeNode],
        _settings: &str,
        _ctx: &Invocation<'_>,
    ) -> Option<Vec<ProjectionNode>> {
        if view_id != PANE_ID || parent.kind != NodeKind::Directory {
            return None;
        }
        let (xml, java) = mybatis_children(children);
        if xml.is_empty() && java.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(1 + xml.len() + java.len());
        out.push(ProjectionNode {
            id: FOLDER_ID.to_string(),
            parent: None,
            kind: ProjectionKind::VirtualFolder {
                label: FOLDER_LABEL.to_string(),
                icon: None,
            },
        });
        // The index's order is the host's (already sorted) order, and a file node
        // before a folder node is what a user expects inside a folder.
        for id in xml.into_iter().chain(java) {
            out.push(ProjectionNode {
                parent: Some(FOLDER_ID.to_string()),
                kind: ProjectionKind::ExistingNode,
                id,
            });
        }
        // The children not named here stay in the pane in native order, after
        // this folder — see the module docs.
        Some(out)
    }
}

/// One directory's MyBatis children, split into mapper XML and mapper
/// interfaces, each keeping the host's own order.
fn mybatis_children(children: &[NativeNode]) -> (Vec<String>, Vec<String>) {
    let mut xml = Vec::new();
    let mut java = Vec::new();
    // One guard for the whole pass: two children must not take the mutex twice.
    let index = crate::indexer::xml_statements();
    for child in children {
        if child.kind != NodeKind::File {
            continue;
        }
        if is_xml(&child.path) {
            if index.is_mapper_file(&child.path) {
                xml.push(child.id.clone());
            }
        } else if is_mapper_interface(&child.path) {
            java.push(child.id.clone());
        }
    }
    (xml, java)
}

fn is_xml(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".xml")
}

/// The Java rule the index uses for a mapper interface: the file name ends in
/// `Mapper` or `Dao`. Checked on the file name only, so a package called `dao`
/// does not match by accident.
fn is_mapper_interface(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let Some(stem) = name.strip_suffix(".java") else {
        return false;
    };
    stem.ends_with("Mapper") || stem.ends_with("Dao")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn node(id: &str, path: &str, kind: NodeKind) -> NativeNode {
        NativeNode {
            id: id.into(),
            path: path.into(),
            label: path.rsplit('/').next().unwrap_or(path).into(),
            kind,
        }
    }

    fn dir(id: &str, path: &str) -> NativeNode {
        node(id, path, NodeKind::Directory)
    }

    fn file(path: &str) -> NativeNode {
        node(path, path, NodeKind::File)
    }

    /// A directory named `parent`, plus the index the pane reads.
    fn paint(children: &[NativeNode]) -> Option<Vec<ProjectionNode>> {
        let host = MockHost::install();
        let mut main = crate::Main;
        main.modify_children(
            PANE_ID,
            &dir("d1", "/project/src/main/resources/mapper"),
            children,
            "{}",
            &host.invocation(),
        )
    }

    /// Index one XML file as a mapper (this is what both the host's feed and the
    /// project-tree warm-up do).
    fn index_mapper(path: &str) {
        crate::indexer::index_source(
            path,
            r#"<mapper namespace="com.acme.UserMapper"><select id="a">SELECT 1</select></mapper>"#,
        );
    }

    #[test]
    fn the_mybatis_files_of_a_directory_are_gathered_under_one_folder() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        index_mapper("/p/UserMapper.xml");
        crate::indexer::index_source("/p/pom.xml", "<project></project>");

        let painted = paint(&[
            file("/p/UserMapper.xml"),
            file("/p/pom.xml"),
            file("/p/UserMapper.java"),
            file("/p/UserService.java"),
            file("/p/RoleDao.java"),
        ])
        .expect("this directory has MyBatis files");

        let folder = &painted[0];
        assert_eq!(folder.id, FOLDER_ID);
        assert_eq!(folder.parent, None);
        assert_eq!(
            folder.kind,
            ProjectionKind::VirtualFolder {
                label: FOLDER_LABEL.into(),
                icon: None
            }
        );
        let gathered: Vec<&str> = painted[1..].iter().map(|node| node.id.as_str()).collect();
        assert_eq!(
            gathered,
            ["/p/UserMapper.xml", "/p/UserMapper.java", "/p/RoleDao.java"],
            "the mapper XML, then the mapper interfaces, in the host's order"
        );
        assert!(
            painted[1..]
                .iter()
                .all(|node| node.parent == Some(FOLDER_ID.into())),
            "{painted:?}"
        );
        // The non-MyBatis files are not named, so the host keeps them in the pane
        // in native order (after this folder).
        assert!(!gathered.contains(&"/p/pom.xml"));
        assert!(!gathered.contains(&"/p/UserService.java"));
    }

    #[test]
    fn an_xml_the_index_does_not_know_as_a_mapper_is_left_alone() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        // Not indexed: the pane cannot claim it is a mapper without reading it,
        // which is exactly what it must not do here.
        let painted = paint(&[file("/p/UserMapper.xml"), file("/p/pom.xml")]);
        assert!(
            painted.is_none(),
            "an unknown XML is not guessed into the MyBatis folder: {painted:?}"
        );
    }

    #[test]
    fn a_directory_with_nothing_mybatis_is_left_untouched() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        assert!(paint(&[file("/p/App.java"), file("/p/pom.xml")]).is_none());
        assert!(paint(&[]).is_none());
    }

    #[test]
    fn only_files_are_gathered_a_subdirectory_with_a_mapper_name_is_not() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        let subdir = dir("d2", "/p/Mapper");
        assert!(
            paint(&[subdir]).is_none(),
            "a folder called `Mapper` is not a mapper interface"
        );
    }

    #[test]
    fn a_pane_is_only_projected_for_its_own_id_and_for_directories() {
        let _guard = crate::indexer::test_index_lock();
        crate::indexer::clear_indexes();
        index_mapper("/p/UserMapper.xml");
        let host = MockHost::install();
        let mut main = crate::Main;
        // Another plugin's pane (or the built-in one) gets no projection.
        assert!(
            main.modify_children(
                "go-folders",
                &dir("d1", "/p"),
                &[file("/p/UserMapper.xml")],
                "{}",
                &host.invocation()
            )
            .is_none()
        );
        // A file has no children to project.
        assert!(
            main.modify_children(
                PANE_ID,
                &file("/p/UserMapper.xml"),
                &[],
                "{}",
                &host.invocation()
            )
            .is_none()
        );
    }

    /// The pane exists only if the manifest declares it and the id the code
    /// checks against matches the declaration: a mismatch makes the host call
    /// `modify_children` with an id the code ignores, and the pane renders as a
    /// plain copy of the native tree with no error anywhere.
    #[test]
    fn the_manifest_declares_this_pane_with_the_id_the_code_uses() {
        let manifest = include_str!("../../plugin.toml");
        assert!(
            manifest.contains("[[contributes.projectViewPanes]]"),
            "the pane is not declared"
        );
        assert!(
            manifest.contains(&format!("id = \"{PANE_ID}\"")),
            "plugin.toml must declare id = \"{PANE_ID}\""
        );
        assert!(
            manifest.contains("title = \"SQL Visualizer\""),
            "the pane's title is the catalog key both locales carry"
        );
        // The pane is a `project.read` consumer, which the plugin already holds.
        assert!(
            manifest.contains("required = [\"project.read\""),
            "the pane needs project.read, and it is already required"
        );
    }

    #[test]
    fn the_java_rule_is_the_index_s() {
        assert!(is_mapper_interface("/p/UserMapper.java"));
        assert!(is_mapper_interface("/p/RoleDao.java"));
        assert!(is_mapper_interface("C:\\p\\UserMapper.java"));
        assert!(!is_mapper_interface("/p/dao/User.java"));
        assert!(!is_mapper_interface("/p/Mapping.java"));
        assert!(!is_mapper_interface("/p/UserMapper.xml"));
    }
}
