# Target layout and behaviour

What Zshell and Zftp have to look and act like. Written down from using Xshell 8 and Xftp 8
(free edition) like any user would. Arrangement and workflow follow them; icons, colours, fonts,
names and longer texts are ours.

## Both programs

- Light grey flat window. Menu bar, then rows that each begin with a grip: standard buttons,
  address bar, links bar (and in Zshell the find bar). A "more" button closes the button row.
- Dialogs are windows of their own, not cards inside the main window.
- On start a **Sessions** window opens over the main window: buttons New (with a menu: Session,
  Folder), Save as, Cut, Copy, Paste, Delete, Properties, Open folder, Search; a path line with
  up and view buttons; a table Name, Host, User Name, Protocol, Port, Description, Modified;
  below it "Show this dialog box at startup", Connect, Close. Double click connects.
- Typing the Name of a new session also fills in the Host until the Host is edited.
- Bars are flat: white fields without a frame over the whole width, and no button to connect.
- Update window: opens over the Sessions window at the start when there is a newer version. Both versions, what is new, a
  tick for "Don't show this again", and Update Now, Release Page, Later. A bar shows the download, and Restart Now
  follows. It waits while another dialog is open, and Enter does nothing in it, because nobody asked for it.
- Panes have a title strip with pin (auto hide at the edge) and close. The strip turns blue while
  the pane has the keyboard, and the tab strip of the terminal grey.
- Session Manager pane at the left: a search field with the magnifier at its right, a tree with
  lines and boxes that starts at "All Sessions" and marks only the name, and a property grid below (Name, Type, Sub items, Host, User Name,
  Protocol, Port, Description) that follows the selection.
- Session tree menu: Open, Open in New Window, Open with the other program, Open Folder,
  Copy Path | Cut, Copy, Paste | Create Shortcut, Delete, Rename, Duplicate | Expand All,
  Collapse All | New > | Show Properties Pane, Properties.
- Sign-in order: host key window (heading, both fingerprints, the random art; Accept Once,
  Accept and Save, Cancel), user name window (server, server software, name, "Remember User
  Name"), then one sign-in window (server, name, software; choose Password, Public Key with a
  key list and passphrase, or Keyboard Interactive). Saved sessions offer "Remember Password"
  or "Remember Passphrase" according to the sign-in method.

## Zshell

- Buttons: New, Open v | Disconnect, Reconnect | Properties v | Find | Encoding v, Font v |
  Zshell, Zftp | Full screen, Lock | Key mapping, Highlight, Triggers, Script | Log start, stop,
  view | New tab group v, Arrange v | more.
- Find bar: field with history, up, down, match case, regular expression, options (Cycle Find
  Results, Highlight on Keyword Input, Find in All Tabs).
- Tabs: status dot, underlined number, name, close. The active tab is filled blue with white bold
  text (grey when the terminal has no focus), a line in the same colour runs under the strip.
  "+" after the last tab; scroll arrows and a tab list at the right.
- A double click on a tab opens the same session once more in a new tab. On a tab whose session has
  ended it does nothing.
- Dragging a tab: along its strip it changes places. Over the tabs of another group it joins them.
  Over the terminals it takes the half at the nearest edge (left, right, top or bottom), and that
  half is shown in blue before the button is let go. Let go outside the window, the session
  opens in a new window with a connection of its own, and the tab stays. The menu can do the same (New Tab Group, Arrange, Split).
- "+" opens a New Tab page: Quick Start with a combo box, new session, open sessions, and Start
  Local Shell.
- The tab stays after a session ends and shows the red dot; the connection story is printed in
  the terminal (connecting, established, closed) and typing reconnects through the menu.
- Status bar: address | SSH2 with lock, terminal type, size, cursor place, "n session" menu, up
  and down arrows, CAP, NUM.
- Bottom rows when turned on: compose bar ("Send text to the current tab only", target menu,
  history), quick command bar ("Double click here to add a new button").
- Panes: Session Manager and Tab Manager left, File Manager right (icons, double click to list),
  Tunneling pane below (File Manager, SSH Channel List, Forwarding Rules).
- Terminal menu: Transfer, Log | Disconnect, Reconnect | Copy, Copy as RTF, Paste, Paste the
  selection | Select All, Select Screen, To Text Editor | Find | Search on web | Paste Local IP
  Address, Paste Remote IP Address | Send Break, Reset, Clear Screen | Full Screen, Send Key
  Input To | Change Color, Capture Term Image.
- Tab menu: New Tab, New Tab Group, Arrange | Tab to Window, Split Vertically, Split
  Horizontally | Reconnect, Duplicate Session, Duplicate SSH Channel | Close | Lock, Close This
  Tab Group, Close Tabs to the Right, Close all Local Tabs, Close Other Tabs, Close All Tabs |
  Rename | Show Numbers, Show Terminal Title, ... | Set Color.
- Proxy list (Name, Type, Host, Port, User Name; Add, Edit, Remove): types SOCKS4, SOCKS4A,
  SOCKS5, HTTP 1.1, SSH Passthrough and Jump Host. Saved sessions never appear in the list by
  themselves. A jump host can take its address from a saved session, and can itself be reached
  through another proxy of the list.
- Session properties window (668 x 630): category tree 145 wide at the left, a heading strip with
  the path ("Connection > SSH > Tunneling"), titled group boxes, and OK, Connect, Cancel stacked
  at the top right.
- Options window: tabs General, Terminal, Log, View, Security, Update, Advanced (a check list);
  OK and Cancel below.
- Tool windows have their buttons in a column at the right and Close below a line: Host Keys
  (Import, Export, Remove, View, Edit CA Keys), User Keys (Generate, Properties, Delete, Import,
  Export), Triggers, Key mapping, Highlight Sets, Color Scheme (preview above the list).

## Zftp

- Menus:
  File: New (Ctrl+N), New Local Tab, Open (Ctrl+O), Close, Save As | Reconnect, Reconnect All |
  Import, Export, Third-party Import | Current Session Properties, Default Session Properties |
  Recent Sessions | Exit.
  Edit: Copy, Paste | Select All, Search (Ctrl+F), Find in Subfolders (F3).
  View: Toolbars, Status Bar | Transfer Queue, Folder Tree, Session Manager, Session Log, Theme |
  Large Icon, Small Icon, List, Details | Arrange Icons by | Refresh.
  Commands: Transfer to Right, Transfer to Left | Transfer Type (ASCII, Binary, Auto), Data
  Connection Type | New (Folder Ctrl+Shift+N, File), Rename, Delete, Change Permissions | FTP
  Command, Synchronized Browsing.
  Tools: Host Key Manager, User Key Manager, New User Key Wizard, Agent, Authentication Profile |
  Master Password | Scheduled Transfer | Synchronize Folders | User Data Folder, Language |
  Options.
  Window: New File Transfer, New Terminal | New Vertical Tab Group, Close All Tabs | tab list.
- Buttons: New, Open v | Disconnect, Reconnect, Properties v, Run (Open, Edit) v | Transfer left,
  Transfer right | Copy, Paste, View type v, Encoding v | Zshell, Zftp | Options | Help | more.
- Address row: address field, User Name field, Password field; Enter connects.
- Starts with one local tab over the whole width. Connecting opens the server in a second tab
  group at the right half. Every group has its own tab strip (dot, name, close; "(Disconnected)"
  after the name when the link is gone).
- Under each strip: back v, forward v, path field with icon and history, bookmark v, up, refresh.
- Table: Name, Size, Type, Modified; for servers also Attributes and Owner. ".." is the first
  row, folders come before files, a click on a heading sorts.
- Double click on a folder enters it, on a file transfers it to the other side.
- File menu: Transfer, Download to Default Folder, Queue, Open, Edit | Copy, Paste | Copy Path |
  Rename, Delete, Change Permissions | New > | Properties. Empty space: Bookmark, View, Arrange,
  Select All, Refresh, Find in Subfolders | Paste | Copy folder path | New | Properties.
- A double click on a tab opens the same place once more, or connects a lost one again. Dragging a tab changes its
  place in the strip. It does not split the window as in Zshell.
- Tab menu: New Local Tab, Duplicate, Rename, Close, Close All | New Vertical Tab Group, Move to
  Next / Previous Tab Group.
- Ctrl+F shows a small filter field at the bottom right of the list.
- The side with the keyboard has a blue frame, the other one a grey one.
- Bottom pane with tabs Transfers and Logs above the table. Transfers: Name, Status, Progress, Size, Local Path,
  direction arrow, Remote Path, Speed, Estimated, Elapsed. Finished jobs leave the list (option).
  Its menu: Open, Open Folder | Transfer Now, Pause, Pause All | Resume, Resume All | Remove,
  Remove All, Remove Finished | Retry All Failed, Retransfer | Status | After all transfers.
- Logs: one line per step with "[#1 of 'name']" in front.
- Status bar: message | transfer type | "File: 1 Folder: 3" or "1 Object(s) are selected" | size.
- When a file exists: name, destination and source with size and date, action (Overwrite, Skip,
  Rename, and Resume when it is shorter), Apply All, OK, Cancel.
- Permissions: number field, three groups of Read, Write, Execute, "Include subdirectories".
- Session properties: tabs General (Site, Login), Options (Connection, Transfer, Startup
  Folders), Advanced (File Filtering); Connect, OK, Cancel below.
- Synchronization: Left and Right (session, folder), direction, Compare, result filters, table
  with both sides, Transfer and Queue.
- Options: General, On Startup, Transfer, Log, Security, Update, Advanced.
