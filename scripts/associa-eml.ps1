# Associa i file .eml a MC - EML Viewer (solo per l'utente corrente, senza privilegi di amministratore)
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectDir = Split-Path -Parent $ScriptDir
$ExePath = Join-Path $ProjectDir "dist\mc-eml-viewer.exe"
if (-not (Test-Path $ExePath)) {
    $ExePath = Join-Path $ProjectDir "target\release\mc-eml-viewer.exe"
}

if (-not (Test-Path $ExePath)) {
    Write-Host "ERRORE: Eseguibile non trovato in: $ExePath" -ForegroundColor Red
    Write-Host "Compila prima l'applicazione con: cargo build --release" -ForegroundColor Yellow
    exit 1
}

$ProgId = "EmlViewer.Email"
$ClassesRoot = "HKCU:\Software\Classes"

# Registra il ProgID dell'applicazione
New-Item -Path "$ClassesRoot\$ProgId" -Force | Out-Null
Set-ItemProperty -Path "$ClassesRoot\$ProgId" -Name "(Default)" -Value "Messaggio Email (MC - EML Viewer)"

New-Item -Path "$ClassesRoot\$ProgId\shell\open\command" -Force | Out-Null
Set-ItemProperty -Path "$ClassesRoot\$ProgId\shell\open\command" -Name "(Default)" -Value "`"$ExePath`" `"%1`""

# Registra l'app in Applications per comparire in "Apri con"
New-Item -Path "$ClassesRoot\Applications\mc-eml-viewer.exe\shell\open\command" -Force | Out-Null
Set-ItemProperty -Path "$ClassesRoot\Applications\mc-eml-viewer.exe" -Name "FriendlyAppName" -Value "MC - EML Viewer"
Set-ItemProperty -Path "$ClassesRoot\Applications\mc-eml-viewer.exe\shell\open\command" -Name "(Default)" -Value "`"$ExePath`" `"%1`""

# Associa l'estensione .eml
New-Item -Path "$ClassesRoot\.eml" -Force | Out-Null
Set-ItemProperty -Path "$ClassesRoot\.eml" -Name "(Default)" -Value $ProgId
New-Item -Path "$ClassesRoot\.eml\OpenWithProgids" -Force | Out-Null
New-ItemProperty -Path "$ClassesRoot\.eml\OpenWithProgids" -Name $ProgId -Value "" -PropertyType String -Force | Out-Null

# Notifica Windows Explorer del cambio associazioni
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ShellNotify {
    [DllImport("shell32.dll", CharSet = CharSet.Auto, SetLastError = true)]
    public static extern void SHChangeNotify(int wEventId, int uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
[ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "Associazione completata per: $ExePath" -ForegroundColor Green
Write-Host ""
Write-Host "Nota Windows 10/11:" -ForegroundColor Cyan
Write-Host "Se Thunderbird era gia impostato come app predefinita, Windows potrebbe mantenere la scelta precedente."
Write-Host "In quel caso fai tasto destro su un file .eml -> 'Apri con' -> 'Scegli un'altra app' -> 'MC - EML Viewer' -> 'Sempre'."
