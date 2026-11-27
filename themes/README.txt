Interface colour themes: one *.theme file each (TOML). Pick one in Settings > Editor.

  name = "My Theme"                  optional; defaults to the file name
  syntax_theme = "base16-ocean.dark" optional; the code colours to use with it

  [colors]
  bg = "#15181d"                     any of: bg_chrome, bg, bg_sidebar, bg_raised, bg_hover, bg_active, bg_current_line, bg_overlay, border, border_strong, text, text_muted, text_faint, accent, text_accent, selection, caret, gutter_text, gutter_active, scrollbar, scrollbar_active, success, warning, error

Nothing is built into the program except the default dark theme. Falcon Editor reads this folder
(next to the executable) and your own ~/.falcon-editor/themes; files in yours win. Edits apply at once.
