//! What the file tree tells assistive technology: the viewport is a named
//! [`Role::Tree`], each row a [`Role::TreeItem`] named by its label, whose
//! state says whether it is selected and, for a folder, whether it is open.

use viso_ui::{Role, SemanticState, Semantics};

/// The viewport's semantics: a tree named `label` (unnamed when empty).
pub(super) fn tree_container(label: &str) -> Semantics {
    if label.is_empty() {
        Semantics::role(Role::Tree)
    } else {
        Semantics::role(Role::Tree).with_label(label)
    }
}

/// A row's semantics: a tree item named by its label.
pub(super) fn tree_item(label: &str) -> Semantics {
    if label.is_empty() {
        Semantics::role(Role::TreeItem)
    } else {
        Semantics::role(Role::TreeItem).with_label(label)
    }
}

/// A row's state: whether it is selected, and a folder's whether it is open
/// (a file never discloses, so it says nothing of that).
pub(super) fn row_state(is_dir: bool, open: bool, selected: bool) -> SemanticState {
    let state = SemanticState::default().with_selected(selected);
    if is_dir {
        state.with_expanded(open)
    } else {
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_is_a_named_tree() {
        assert_eq!(tree_container("Files").role, Role::Tree);
        assert_eq!(tree_container("Files").label.as_deref(), Some("Files"));
        assert_eq!(tree_container("").label, None, "an empty name is unnamed");
    }

    #[test]
    fn a_row_is_a_named_treeitem() {
        let item = tree_item("main.rs");
        assert_eq!(item.role, Role::TreeItem);
        assert_eq!(item.label.as_deref(), Some("main.rs"));
    }

    #[test]
    fn a_folder_row_carries_expanded_and_selected() {
        let open = row_state(true, true, true);
        assert_eq!(open.expanded, Some(true));
        assert_eq!(open.selected, Some(true));
        let shut = row_state(true, false, false);
        assert_eq!(shut.expanded, Some(false));
        assert_eq!(shut.selected, Some(false));
    }

    #[test]
    fn a_file_row_carries_only_selected() {
        let s = row_state(false, false, true);
        assert_eq!(s.expanded, None, "a file never discloses");
        assert_eq!(s.selected, Some(true));
    }
}
