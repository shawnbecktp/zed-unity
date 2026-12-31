> [!IMPORTANT]
> Remove this line to confirm you've reviewed this PR before submitting.

# Zed Unity

This fork includes UnityEvent reference navigation and keeps the Agent panel for external ACP agents, including Codex and Claude Code. Zed account sign-in and Zed’s native agent are disabled. Build the macOS app with `script/bundle-mac` using Zed's macOS build prerequisites, the .NET 8 SDK, and the Rust `wasm32-wasip2` target. Open **Zed Unity** and select **Install Unity support** during onboarding. You can return to setup through **zed: open onboarding**. The C# extension downloads from Zed's public registry. UnityEvent References and its runtime come from the app bundle.

Press **Shift** twice to open **Search Everywhere**. Start typing to find files, symbols, editor actions, and text in your project. Use **Tab** or **Shift+Tab** to switch categories, **Enter** to open a result, and **Esc** to return. Alternate keymaps are available under **Base Keymap** in Settings.

Right-click a CSV tab and choose **Open Spreadsheet**. You can also paste CSV into an untitled or plain text tab when the first two records have matching column counts.

Double-click a cell or column heading to edit it. **Enter** starts or finishes editing a selected cell, **Tab** moves to the next cell, and **Esc** cancels the current edit. Drag a column heading to change its position. **Undo** and **Redo** work for edits and column moves.

Use **Save** in the spreadsheet tab to write the values and column order to the CSV. Sorting and filtering only affect the view. The spreadsheet follows source edits until you have pending spreadsheet changes. Save those changes before editing the source tab to avoid a conflict.

Middle-click a symbol to open a quick usages modal with file paths, line numbers, and highlighted code snippets. Filter the list, press Enter to open a usage, or choose **Open in tab** to show all references in the full dedicated tab view.

Use the selector above the project tree to switch views. **Unity** shows `Assets`, `Packages`, and `ProjectSettings` without `.meta` files. **Solution** filters the tree to .NET source, solution, project, and assembly definition files, excluding generated caches. **Files** shows the regular file tree. Click the crosshair button, **Select Opened File**, to expand and highlight the active file. It switches to Files when the selected view excludes that file. The same command is available in the command palette as **project panel: select opened file**.

Place the caret on a C# class or method declaration to see its usage count after inline Git blame. Click the count to open the references. When a scene or prefab is among the results, click **Unity objects** to see the GameObject names, asset paths, and line numbers. For a component class, the list shows its attachments. For a method, it shows the objects that own its serialized UnityEvent listeners. The same names appear when hovering over the declaration. Unity asset lookup covers text-serialized scenes and prefabs under `Assets`, including direct component attachments and persistent calls to local component targets. Inherited callbacks, overloaded UnityEvent methods, and prefab instance overrides are outside its scope.

For a development build, place the archive beside the editor binary before launch, for example `script/package-unity-extension osx-arm64 target/debug/unity-event-references.tar.gz`. Use the .NET runtime identifier matching the editor's target architecture.
