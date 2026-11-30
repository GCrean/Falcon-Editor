Per-file-type configuration lives here, one file per file type, named after it: Rust.actions,
C++.actions, Python.actions ... (TOML syntax).

A file holds, for its file types:
  extensions = [...]        which files it applies to
  [lsp]                     the language server (command, args, language_id, root_markers, env, port,
                            init_options = a JSON object sent as the server's initializationOptions)
  [dap]                     the debug adapter (command, args, port, adapter_type, launch_defaults)
  [bsp]                     the build server, Build Server Protocol (command, args, root_markers, env)
  [psp]                     the preview server, Preview Server Protocol (command, args, format, root_markers, env, port, pipe, internal)
                            internal = true: the editor's own web view shows the file (html, svg, png, jpg, gif, webp, bmp, tiff);
                            no server program is needed
  [[action]]                menu items and shortcuts (id, label, menu, shortcut, command, args, cwd)

Nothing is built into the program. Falcon Editor reads this folder (next to the executable) and
your own actions folder (~/.falcon-editor/actions); files in yours win. Changes are picked up
automatically.
