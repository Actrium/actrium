# Windows ACTR rendering Helper

`Build.ps1` builds the Win32 Fabric Helper and its offline Host bundle.
Run it from a Visual Studio x64 developer PowerShell with Node.js, CMake,
and the repository's JavaScript dependencies available.

```powershell
pwsh -File windows/rnw/Build.ps1
```

Set `ACTRIUM_WINDOWS_RNW_HELPER` to the absolute path printed by the build
to use it from a development copy of the WinForms application. For a
portable layout place the Helper's output directory under `rnw` beside
`Actrium.exe`.

The Host accepts packages and owns navigation, permissions and Service
sessions. The renderer protocol assigns each view a Tab ID and generation.
The open command carries its verified launch properties. The separate attach
command supplies a validated parent window. Window positioning, visibility
and focus belong to `IActrTabPresentation` and its child-window implementation.

The existing HWND responsiveness probe documents the input queue limitation
when the Helper's UI thread is suspended. A signed Keel V1 fixture has
rendered a first frame through the WinForms startup file route.
[Child-window test](../tests/rnw/hwnd/README.md)
