//! Everything a key, the palette or the command line can trigger.

macro_rules! actions {
    ($($variant:ident $name:literal $text:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Action { $($variant,)* }

        impl Action {
            pub fn all() -> &'static [Action] {
                &[$(Action::$variant,)*]
            }
            pub fn name(&self) -> &'static str {
                match self { $(Action::$variant => $name,)* }
            }
            pub fn describe(&self) -> &'static str {
                match self { $(Action::$variant => $text,)* }
            }
        }
    };
}

actions! {
    Left "left" "Move left",
    Down "down" "Move down",
    Up "up" "Move up",
    Right "right" "Move right",
    RowStart "row-start" "Go to the start of the row",
    RowEnd "row-end" "Go to the end of the row",
    NextWord "next-word" "Forward 4 bytes",
    PrevWord "prev-word" "Back 4 bytes",
    FileStart "file-start" "Go to the first byte",
    FileEnd "file-end" "Go to the last byte",
    PageDown "page-down" "Down one page",
    PageUp "page-up" "Up one page",
    HalfDown "half-down" "Down half a page",
    HalfUp "half-up" "Up half a page",
    Insert "insert" "Insert before the cursor",
    Append "append" "Insert after the cursor",
    Replace "replace" "Overwrite from the cursor",
    Visual "visual" "Select bytes",
    Normal "normal" "Back to normal mode",
    Delete "delete" "Delete the selection or byte",
    Undo "undo" "Undo the last change",
    Redo "redo" "Redo the last undone change",
    CopyHex "copy-hex" "Copy as hex",
    CopyText "copy-text" "Copy as text",
    CopyC "copy-c" "Copy as a C array",
    Paste "paste" "Paste hex bytes",
    PasteText "paste-text" "Paste text as raw bytes",
    ToggleBookmark "toggle-bookmark" "Add or remove a bookmark",
    NextBookmark "next-bookmark" "Go to the next bookmark",
    PrevBookmark "prev-bookmark" "Go to the previous bookmark",
    Bookmarks "bookmarks" "List the bookmarks",
    Strings "strings" "List the strings in the file",
    Fields "fields" "List the fields of the template",
    Search "search" "Search for hex, text, regex or a number",
    NextMatch "next-match" "Go to the next match",
    PrevMatch "prev-match" "Go to the previous match",
    NextDiff "next-diff" "Go to the next difference",
    PrevDiff "prev-diff" "Go to the previous difference",
    Command "command" "Enter a command or offset",
    Palette "palette" "Find any action",
    TogglePane "toggle-pane" "Switch between hex and text",
    ToggleEndian "toggle-endian" "Switch byte order",
    ToggleInspector "toggle-inspector" "Show or hide the inspector",
    ToggleMinimap "toggle-minimap" "Show or hide the minimap",
    NextTheme "next-theme" "Switch to the next theme",
    Save "save" "Save the file",
    Quit "quit" "Quit",
    ForceQuit "force-quit" "Quit and discard changes",
}

impl std::str::FromStr for Action {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let found = Self::all().iter().find(|a| a.name() == s);
        found
            .copied()
            .ok_or_else(|| format!("unknown action `{s}`"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    Visual,
    Command,
    Search,
    Palette,
    Bookmarks,
    Strings,
    Fields,
    Confirm,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_round_trips_by_name() {
        for a in Action::all() {
            assert_eq!(a.name().parse::<Action>().as_ref(), Ok(a));
        }
        assert!("no-such-thing".parse::<Action>().is_err());
        assert_eq!(Action::FileStart.name(), "file-start");
    }

    #[test]
    fn every_action_has_a_unique_description() {
        let set: std::collections::HashSet<_> =
            Action::all().iter().map(|a| a.describe()).collect();
        assert_eq!(set.len(), Action::all().len());
        assert!(!set.contains(""));
    }
}
