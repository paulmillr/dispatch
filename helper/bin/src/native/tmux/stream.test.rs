use super::plain;

/// A user's buffer name with a space reaches the pasteboard again (TmuxIntegrationTests
/// testProgramCopyReachesPasteboardByteForByte: `claude copy`); what is live inside double quotes to tmux or a shell is
/// refused, as are control characters, other bytes and names past 64 bytes.
#[test]
fn a_buffer_name_is_read_back_only_when_inert_in_double_quotes() {
    for name in ["buffer0", "claude copy", "a#b", "it's", "x;y", "~home", "%1", "a-b_c.d", &"n".repeat(64)] {
        assert!(plain(name), "{name:?} is refused");
    }
    for name in ["", "a$b", "a`b`", "a\\b", "a\"b", "a!b", "a\nb", "a\tb", "a\x7fb", "caf\u{e9}", &"n".repeat(65)] {
        assert!(!plain(name), "{name:?} is read back");
    }
}
