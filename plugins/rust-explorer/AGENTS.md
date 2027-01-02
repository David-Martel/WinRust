# rust-explorer

The file manager, Recycle Bin and desktop. `main.rs` wires modules, re-exports shared state and runs `main()`; `state.rs` holds shared types/TLS state, `wndproc/` holds the main window procedure, `wall.rs` paints desktop wallpaper, `main_helpers.rs` holds startup/fullscreen helpers, and `main_tests.rs` holds tests. Test with `scripts\check.ps1 -p rust-explorer`; look at it with `scripts\shot-window.ps1 rust-explorer out.png C:\Windows`.

Tests that call `ImageList_Destroy` after destroying a list view must set `LVS_SHAREIMAGELISTS`
before attaching the handle. Otherwise [Windows frees it with the control](https://learn.microsoft.com/en-us/windows/win32/controls/lvm-setimagelist).
See the [grouped reload](src/ui/tests.rs) and [virtual grid](src/ui/range_sel.rs) fixtures and
the [production list views](src/handlers/mod.rs). Check the live style before attachment and verify both cleanup calls.

Run the [shortcut arrow fixture](src/desk_arrow.rs) in its own process when changing bitmap ownership.
`cargo test --locked -p rust-explorer --bin rust-explorer desk_arrow::tests::arrow_loads_from_imageres_and_sits_in_the_bottom_left -- --exact`
must run one test. Clear the thread-local image cache before [GDI+ shutdown](https://learn.microsoft.com/en-us/windows/win32/api/gdiplusinit/nf-gdiplusinit-gdiplusshutdown).
A concurrent test can keep GDI+ alive and hide disposal during thread teardown.
The Rust review of `arrow_loads_from_imageres_and_sits_in_the_bottom_left` at blob
`c27f0355457efc261ab9b6dae6a35351ac9b6ff5` accepted the cleanup order and retained the pixel checks.
The stock image assertion assumes no custom shortcut icon override.

A folder is listed by [`listing/entries.rs`](src/listing/entries.rs) (`FileFullDirectoryInfo` in 64 KB batches, else
`read_dir`). Its [tests](src/listing/entries_tests.rs) compare it with the `read_dir` loop it replaced; time both with
`WINRUST_BENCH_FOLDER=<folder>` and `-- --ignored --nocapture listing_both_ways`.

| Path under `src/` | What |
|---|---|
| `actions/` | open, new, rename, paste (`pasted.rs`: select what came), properties and ZIP handling (`mod.rs`, submodules; `as_admin.rs` = a new item where only an administrator may write; `opening.rs` = what Enter and a double click open). A transfer with a share or slow drive on either end is judged on a worker (copier or Shell), and the write probe (it creates a file) is skipped there: the copy says what fails. Goto's "Copy to" / "Move to" take the same route. |
| `appchooser/` | the "Choose an app" window of "Open with…" (#667): search field, handlers + Start menu programs, "Browse…" last. |
| `ask_delete.rs` | the question before files go to the Recycle Bin (#1931) and Shift+Delete permanent delete confirmation default (#4160). A delete that cannot go to a bin says it is permanent: a share always, a cloud drive that looks like a disk when Windows has no volume name for it (such an rclone mount has no bin; Google Drive keeps its own). |
| `batch_rename/` | Rename (F2, toolbar, menus): the name box on one item, a window for several (`mod.rs`, `dialog.rs`; pure: `layout.rs` where its parts are, `plan.rs` new names and conflicts, `steps.rs` order and swaps). |
| `checksum.rs` | "SHA-256 checksum" of one file: progress, result and the comparison with the checksum on the clipboard, in one task dialog on its own thread. |
| `clipcue.rs` | the cue on files waiting on the clipboard (#681): cut = dimmed icon, copy = outline. |
| `desk/` | desktop icon layout, drag-and-drop and Wallpaper Engine host; `grid.rs` is the icon grid: each monitor's part with its own cell size, and which cell an icon gets (pure, tested). |
| `desk_alpha/` | Unified Windows 11-style 32-bit ARGB desktop compositor (`mod.rs`, `font.rs`, `label.rs`, `render.rs`, `input.rs`, `hit.rs`). On a desktop on a share or slow drive, painting reads no file icon: the `rowicons/` workers do. |
| `desk_arrow.rs` | Shortcut arrow overlay (`imageres.dll` icon 163 / Windows `Shell Icons` value 29), visibility toggle (`no-shortcut-arrows`), and cross-window live broadcast (#3778, #3949). |
| `desk_icons.rs` | High-DPI desktop shell icon extraction (SHIL_LARGE / EXTRALARGE / JUMBO with GDI+ bicubic scaling) and translucent drag ghost bitmaps. |
| `desk_metrics.rs` | Desktop icon metrics: the icon size, the grid cell and the label font, in DIP. |
| `desktop/` | the desktop: icon options and its background menu. `watch.rs` follows the desktop folders (#286) and arms a broken watch again, with a growing pause. |
| `details/` | the details pane on the right of the list (`mod.rs`, `snapshot.rs`, `layout.rs`, `paint.rs`, `window.rs`). A share or slow drive is not asked for a date or an icon. |
| `edits.rs` | the subclassed edit boxes. |
| `exact.rs` | std::fs for files whose name an ordinary path cannot say (`foo.`, `nul`): file jobs use it as `fs`; a row's file is `row_path`, never `dir.join(name)`. |
| `explorer_pins.rs` | Windows Explorer's pinned Quick access folders, read from its `.automaticDestinations-ms` Jump List (`DestList` stream) so a first run can import them (#1109). |
| [`fences/`](src/fences/mod.rs) | Desktop fences, mirrored folders, painting, menus and OLE drops. The watchdog logs up to three missed probes. Keep hang diagnostics outside the affected process to avoid freezing the desktop during icon loads. Painting keeps failed icon look-ups for a while (`icons.rs`) and draws items on a share or slow drive by name. Mirrored folders are read by one worker a folder, never on the desktop's thread, and less often while unavailable (`mirror.rs`; the worker stays while the folder is mirrored, `readers.rs`; which file an item is, `place.rs`: from the disk or the desktop listing, never guessed); an item leaves its fence only when its desktop folder was listed without it (`prune.rs`). |
| `finding/` | search, folder sizes, network drives and the pane's "Recent files" (`mod.rs`, `providers.rs` = where a picture or icon of a file may come from, automatic folder sizes and dates leave out shares and cloud drives (`sizes.rs`; a size the user asks for is still walked), `gone.rs`, `indexed.rs` = answers of the rust-search service, on workers, `net.rs`, `lan.rs` = the computers of the Network page, `recent.rs`, `scope.rs`, `local.rs`, `sizes.rs`). |
| `folders.rs` | what is remembered about each folder: its sort order, its view (a folder without one takes that of the nearest folder above) and how often it is opened (`folders.txt`). |
| `goto/` | Goto context submenu: hot-reloaded `goto.txt` bookmarks, quick access, drives, and copy/move to favorite folders (`mod.rs`, `config.rs`, `action.rs`). |
| `handlers/` | the big arms of the window procedure. |
| `icons_only.rs` | "Always show icons, never thumbnails" (#2856): Windows `IconsOnly` setting and `DisableThumbnails` policy, live sync across windows and desktop. |
| `jobs/` | Background file jobs (`mod.rs`, `walk.rs`, `volume.rs`, `copy.rs`, `delete.rs`, `archive.rs`, `tar_rar.rs`). One copy thread to or from a share or a cloud drive (`common::location`); a move there still compares every byte before the source goes. |
| `jump_list.rs` | the pinned folders in the taskbar's Jump List (#3238): written at window start and after each change of the pins, on a thread of its own. |
| `labels.rs` | colour labels of folders (#2191): the file, the menu, the "Favorites" of the left pane. |
| `lanes.rs` | one worker per volume for what asks a volume something off the window's thread: a drive that hangs holds its own worker only, and gets no second one. |
| `layouts/` | desktop icon history, manual checkpoints and undo restore. |
| `listing/` | reading a folder into rows, sorting and grouping them; `reader.rs` reads away from the UI thread (`start` = the window's first folder, `front` = the tab left in front after one closed, both with an empty "Loading…" list if it takes long; `go`, `go_tab`, `reload`; work that needs the new rows goes into `go_then`/`reload_then`), `refresh.rs` is the 1.5 s poll (`poll.rs`: a disk is read again only when its folder time moved, a share or a cloud that Windows calls a disk, `winrust_common::location`, is listed whole and compared; `pace.rs`: how seldom, 6 s to 2 min by what the listing cost, longer after failures, and at once on F5 or on coming back to the window), takes changed files in place and leaves a folder deleted elsewhere for its nearest parent, `load` reads at once, `relist` lays out the rows already read; `icon_groups.rs` fills the grouped icon view by differences, `pictures/` (`mod.rs`, `cache.rs`, `imagelist.rs`, `inbox.rs`, `later.rs`) drains thumbnails within a 128 MB native backing cap and caches warm/negative results across reloads. Warm pictures have a separate 48 MiB / 2700-picture limit, with less visited folders evicted first. The folder on screen, opened again on a share or slow drive, is read as `reload` does. |
| `main.rs` | module declarations, re-exports and `fn main()`. |
| `main_helpers.rs` | `namespace_target`, `bin_wanted`, `focus_is_text_input`, `toggle_fullscreen`. |
| `main_tests.rs` | unit tests moved out of `main.rs`. |
| `menu/` | WinRust menu drawing on top of native, keyboard-accessible popup menus. |
| `menus/` | the context menus and "open terminal here" (`kinds.rs`: folder or file, from the rows on a share or slow drive). |
| `navigate/` | going to folders, the address bar, tabs, views and drive names (`mod.rs`, `view.rs`, `zoom.rs` = frame-paced Ctrl+wheel zoom, `tabs.rs`, `scrolls.rs`, `targets.rs` = names of the places and what is above each, `asked.rs` asks off the window whether a typed path on a slow drive is a file, `typed.rs` makes a full path of what is typed there (`..`, `Sub`, `shell:startup`), `ejected.rs` closes the tabs of an ejected drive). |
| `newfile/` | "New" submenu: registry ShellNew file types with their icons, plus "Shortcut…" (`shortcut.rs`, #1888) and "New file type…". |
| `openwith.rs` | "Open with…" (#667): Windows' picker when Explorer is the shell, else our own list of the file type's programs (`IAssocHandler`) and "Choose another app…". |
| `ownstyle.rs` | the file manager's own theme (#1426, "Theme" in the View menu): as the bar, as Windows' app mode, or a fixed style. |
| `pins.rs` | Rust Explorer's ordered Quick access list, independent of the Windows Shell's pins. |
| `places.rs` | wallpaper, the saved window place and where the desktop icons may go. |
| `power.rs` | The shut-down box behind Alt+F4 on the desktop (#189). |
| `preview.rs` | A bigger picture next to the pointer while it rests on a picture or a video (#139). A cloud-only file shows the picture the cloud has of it and is not downloaded. The preview, row and desktop thumbnails, the details pane and per-file icons ask `finding::Source` first: on a cloud drive that looks like a disk (Google Drive, rclone) only what Windows has cached is shown, else the icon of the type; shares are read as disks are. |
| `progress/` | Windows 11 style file-operation progress dialog and `panel.rs`. |
| `reach.rs` | whether a share or a slow drive (`common::location`) is there, without asking on a window's thread: one cache entry and at most one worker per share or drive, "not reachable now" after 3 s without an answer, asked again after 30 s and when drives or the network change. Local disks are asked directly. A target that does not answer stays in the menu, marked; `menus/` takes the kind of a row on such a drive from the listing, and `goto/` shows a bookmark there by its name and asks a worker file or folder before opening it, unless it ends in `\` (folder); "Add" closes a file without an extension with a `.`. A worker's answer acts only while its navigation is current (`navigate::ask_then`). |
| `recycle/` | rust-explorer --bin: the Recycle Bin window (reads `$Recycle.Bin\<SID>\$I*`; `follow.rs`: the open window follows the bin). |
| `rowicons/` | the icons of the file list (`mod.rs`, `queue.rs`): extension and per-file icons read on background threads and drained in coalesced UI slices, the row drawn last first. |
| `sh/` | Shell COM integration: file ops, portable/MTP, clipboard/thumbs, context menu, drag-and-drop (`mod.rs`, `portable.rs`, `fileop.rs`, `rename_sink.rs`, `clip.rs`, `later.rs` = pictures Windows is still making (OneDrive), `menu_util.rs`, `menu.rs`, `bg_menu.rs`, `drop_util.rs`, `drop.rs`, `tab_drop.rs`). |
| `selmenu.rs` | "Select" in the folder's menu: all, none, invert. |
| `share/` | The Share submenu: the Windows share dialog, the share window of the program that syncs the files (`cloud.rs`), apps, `share.txt`. |
| `shellwin.rs` | Makes the file manager findable as a shell window (`SHOpenFolderAndSelectItems`). |
| `slideshow.rs` | Windows' desktop slideshow (`slideshow.ini`, `Desktop Slideshow` key), moved on by a background thread while Explorer is not the shell (#1934). |
| `startup.rs` | the command line and handing a folder to an open window. |
| `state.rs` | shared types (`Row`, `Hist`, `Tab`, `State`), constants (`MENU_*`, `BIN`) and TLS state. |
| `thumbicons/` | asynchronous, cached placeholder icons for the thumbnail and grouped icon views (`mod.rs`, `cache.rs`, `queue.rs`: extracts high-DPI shell icons off the UI thread and installs them in paced UI slices). |
| `thumbq.rs` | which picture of a folder is made next: on-screen rows first, queued + in-flight asks capped at two screenfuls and far asks pruned at each look, so decodes stay demand-paced (#4267; pure, tested). |
| `ui/` | window look and controls (`mod.rs`, `dialog_dpi.rs` = a dialog at the scale of its own monitor, `frame.rs`, `thumb_rename.rs`, `list_draw.rs`, `overlays/` (`mod.rs`, `checks.rs`: shortcut arrows and item check boxes (#2759)), `groups.rs`, `columns.rs`, `column_drag.rs`, `fitted.rs` = the columns next to the names (off by default), `marquee.rs`, `list_proc.rs`, `tab_bar.rs`, `layout.rs`, `paint.rs`, `status.rs`, `tips.rs`, `chrome.rs`, `nav_pins.rs`, `drives.rs`, `drive_scan.rs` = the drive table: letters at once from what Windows knows without asking a drive, then label, free space and icon from one worker per drive (`../lanes.rs`), a share or a cloud asked for its space once a minute and after our own copy or delete, no usage bar for a capacity of a petabyte and more; `nav_sections.rs` = the three folding sections of the left pane, `nav_sections/save.rs` = the row that saves the `\\server` place on screen, `drive_tiles.rs`, `nav_layout.rs`, `nav_bar.rs` = the scrollbar of the left pane, `nav_paint.rs`, `nav_icons.rs` = the pane's coloured icons (off by default), `tests.rs`). |
| `undo/` | Ctrl+Z / Ctrl+Y undo and redo of file operations; `menu.rs` = their rows in the folder's menu. |
| `viewmode.rs` | the named views (extra large, large, medium, small icons, details) and their menu. |
| `wall.rs` | desktop wallpaper painting. |
| `wndproc/` | main window procedure (`mod.rs`, `events.rs`). |
| `zipx/` | Our own ZIP engine (`mod.rs`, `huffman.rs`, `deflate.rs`, `inflate.rs`, `write.rs`, `read.rs`, `names.rs`). |

`picker/src/` holds the Open dialog and the folder chooser: `lib.rs` (public API, `View`, `run`, `open`), `folder.rs` (`choose_folder`: ours or Windows'), `window.rs` (window procedure, layout, controls, navigation, shortcuts), `listing.rs`, `paint.rs` and `main.rs`.
