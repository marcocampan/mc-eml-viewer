# Rimuove l'associazione di MC - EML Viewer per i file .eml (utente corrente)
$ErrorActionPreference = "SilentlyContinue"

$ProgId = "EmlViewer.Email"
$ClassesRoot = "HKCU:\Software\Classes"

Remove-Item -Path "$ClassesRoot\$ProgId" -Recurse -Force
Remove-Item -Path "$ClassesRoot\Applications\eml-viewer.exe" -Recurse -Force
Remove-Item -Path "$ClassesRoot\Applications\mc-eml-viewer.exe" -Recurse -Force
Remove-ItemProperty -Path "$ClassesRoot\.eml\OpenWithProgids" -Name $ProgId -Force

$currentDefault = (Get-ItemProperty -Path "$ClassesRoot\.eml" -Name "(Default)")."(Default)"
if ($currentDefault -eq $ProgId) {
    Remove-ItemProperty -Path "$ClassesRoot\.eml" -Name "(Default)" -Force
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ShellNotifyRemove {
    [DllImport("shell32.dll", CharSet = CharSet.Auto, SetLastError = true)]
    public static extern void SHChangeNotify(int wEventId, int uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[ShellNotifyRemove]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "Associazione MC - EML Viewer rimossa." -ForegroundColor Green
