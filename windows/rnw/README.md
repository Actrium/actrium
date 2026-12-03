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

## Portable Windows build

Run `windows/packaging/package-rnw.ps1` from an x64 developer PowerShell
with Rust, protoc, .NET 8, Node.js and CMake. Supply the patched C#
generators described in the [FFI probe instructions](../tests/ffi/README.md).

```powershell
$packageOptions = @{
    CoreBindgen = 'target/windows-bindgen/core/bin/uniffi-bindgen-cs.exe'
    RuntimeBindgen = 'target/windows-bindgen/runtime/bin/uniffi-bindgen-cs.exe'
    OutputDirectory = 'target/actrium-portable'
}
& windows/packaging/package-rnw.ps1 @packageOptions
```

Run `Actrium.exe` from the output directory. It includes the .NET desktop
runtime and the local RNW dependencies. Web pages require the system
WebView2 Runtime. The folder includes no signing keys or preset Realm
credentials. For manual acceptance, add a trusted public key and open a
signed Guest package. Use its input field to test Chinese IME. Verify
history and bookmarks from the WinForms menu.
