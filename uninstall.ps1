$ErrorActionPreference = "Stop"

$Clsid = "{7e4d3a91-5c2b-4f8e-9a10-3c6d8e2f1b47}"
$ThumbHandlerIid = "{E357FCCD-A995-4576-B01F-234630154E96}"

foreach ($ext in @(".psd", ".psb")) {
    $ShellExKey = "HKCU:\Software\Classes\$ext\ShellEx\$ThumbHandlerIid"
    if (Test-Path $ShellExKey) {
        $val = (Get-ItemProperty -Path $ShellExKey -ErrorAction SilentlyContinue)."(default)"
        if ($val -eq $Clsid) {
            Remove-Item -Path $ShellExKey -Recurse -Force
        }
    }
}

$ClsidKey = "HKCU:\Software\Classes\CLSID\$Clsid"
if (Test-Path $ClsidKey) {
    Remove-Item -Path $ClsidKey -Recurse -Force
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "Desinstallation terminee." -ForegroundColor Yellow
