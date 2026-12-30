# Check wisp on Windows for CI, as ci/macos.sh does on macOS: start the form
# app (ci/probe/examples/form.rs) and inspect it through .NET's UI Automation
# client, as a screen reader would (ci/uia.cs). Run with Windows PowerShell.
# Output: uia.log and form.log.

$ErrorActionPreference = "Stop"
cargo build --manifest-path ci/probe/Cargo.toml --example form
if ($LASTEXITCODE) { exit 1 }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "ci/probe/target" }

Add-Type -Path ci/uia.cs -ReferencedAssemblies UIAutomationClient, UIAutomationTypes, WindowsBase -IgnoreWarnings
$form = Start-Process -FilePath "$target/debug/examples/form.exe" -PassThru -RedirectStandardOutput form.log -RedirectStandardError form-err.log
Start-Sleep -Seconds 3
try {
    $failed = [WispUia]::Run($form.Id)
} catch {
    $failed = 1
    [WispUia]::Lines.Add("FAIL the client stopped: $_")
}
Stop-Process -Id $form.Id -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
[WispUia]::Lines
[IO.File]::WriteAllLines("$PWD\uia.log", [WispUia]::Lines)
Get-Content form.log, form-err.log

# What the app was told; a password is never printed, only its length.
$log = Get-Content form.log -Raw
foreach ($want in @("msg Inc", "msg Check(true)", "msg Volume(7.0)", "msg Volume(8.0)", 'msg Name("hello")', "msg Secret of 2 characters")) {
    if ($log -and $log.Contains($want)) { "ok   the app got: $want" } else { "FAIL the app never got: $want"; $failed = 1 }
}
exit [int]($failed -ne 0)
