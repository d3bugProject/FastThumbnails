$ErrorActionPreference = "Stop"

$Clsid = "{7e4d3a91-5c2b-4f8e-9a10-3c6d8e2f1b47}"
$ThumbHandlerIid = "{E357FCCD-A995-4576-B01F-234630154E96}"
$DllPath = Join-Path $PSScriptRoot "target\release\psd_thumbnail_provider.dll"

if (-not (Test-Path $DllPath)) {
    Write-Error "DLL introuvable : $DllPath. Lance 'cargo build --release' d'abord."
}

# 1. Enregistrement du serveur COM (HKCU, sans droits admin)
$ClsidKey = "HKCU:\Software\Classes\CLSID\$Clsid"
$InprocKey = "$ClsidKey\InprocServer32"
New-Item -Path $ClsidKey -Force | Out-Null
Set-ItemProperty -Path $ClsidKey -Name "(Default)" -Value "Rust PSD Thumbnail Provider"
New-Item -Path $InprocKey -Force | Out-Null
Set-ItemProperty -Path $InprocKey -Name "(Default)" -Value $DllPath
Set-ItemProperty -Path $InprocKey -Name "ThreadingModel" -Value "Apartment"

# 2. Association aux extensions .psd et .psb
foreach ($ext in @(".psd", ".psb")) {
    $ShellExKey = "HKCU:\Software\Classes\$ext\ShellEx\$ThumbHandlerIid"
    New-Item -Path $ShellExKey -Force | Out-Null
    Set-ItemProperty -Path $ShellExKey -Name "(Default)" -Value $Clsid
}

# 3. Notifier l'Explorateur Windows du changement
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "Installation reussie ! DLL : $DllPath" -ForegroundColor Green
