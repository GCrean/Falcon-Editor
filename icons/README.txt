Icon themes: every folder in here is a theme (pick one in Settings > Editor). A theme is a list of
image files named after what they show (svg, png, jpg, gif, webp or bmp):

  rs.svg  py.svg  toml.svg   files with that extension
  makefile.svg  cargo.toml.svg   a file with exactly that name (wins over the extension)
  folder.svg  folder-open.svg    folders (closed, expanded)
  folder-src.svg  folder-src-open.svg   a folder with exactly that name (src, tests, .git, ...)
  default.svg                    every file that has no icon of its own

A file without an icon here shows default.svg; without that, the built-in icon. Nothing is built into the
program except those built-in icons. Falcon Editor reads this folder (next to the executable) and your own
~/.falcon-editor/icons; a theme of the same name in yours replaces the shipped one. Edits apply at once.

Themes included
  Colorful, Minimal    drawn for Falcon Editor.
  Material             Material Icon Theme by Philipp Kief (MIT licence, see Material/LICENSE.txt),
                       https://github.com/material-extensions/vscode-material-icon-theme
  Catppuccin Mocha     Catppuccin Icons for VSCode (MIT licence, see the LICENSE.txt in each folder),
  Catppuccin Latte     https://github.com/catppuccin/vscode-icons  (Mocha is dark, Latte is light)
