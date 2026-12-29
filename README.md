# MC - EML Viewer

[![Latest Release](https://img.shields.io/github/v/release/marcocampan/mc-eml-viewer?style=flat-square&label=versione)](https://github.com/marcocampan/mc-eml-viewer/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/marcocampan/mc-eml-viewer/total?style=flat-square&label=download)](https://github.com/marcocampan/mc-eml-viewer/releases/latest)
[![License: MIT](https://img.shields.io/badge/licenza-MIT-blue?style=flat-square)](LICENSE)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%20%2F%2011%20(64--bit)-0078D6?style=flat-square)

Applicazione desktop leggera e velocissima per **Windows**, scritta in **Rust**, per aprire file `.eml`, leggerne il contenuto (HTML, testo semplice, sorgente e intestazioni) e gestire/salvare gli allegati in un attimo.

Realizzata da **Marco Campana** — [marcocampana.net](https://marcocampana.net)

## Download

Scarica l'eseguibile singolo portabile **`mc-eml-viewer.exe`** dalla pagina [**Releases**](https://github.com/marcocampan/mc-eml-viewer/releases/latest).

1. Salva `mc-eml-viewer.exe` nella cartella che preferisci (non richiede installazione né DLL esterne).
2. Avvialo e clicca **"Associa .eml"** in alto a destra per registrarlo su Windows e aprire i file `.eml` con doppio clic.

### Requisiti di sistema
- **Windows 10 o Windows 11 (64-bit)**
- **Microsoft Edge WebView2 Runtime** (già preinstallato su tutti i sistemi Windows 10/11 aggiornati)

## Caratteristiche principali

- **Eseguibile singolo standalone**: nessun installer né DLL esterne (`WebView2Loader.dll` sostituita da un loader in puro Rust che utilizza il runtime Microsoft Edge WebView2 già integrato in Windows).
- **Avvio e parsing istantanei**: apre i file `.eml` in pochi millisecondi senza finestre console.
- **Visualizzazione completa**:
  - **HTML** in iframe sandboxed (senza script), risoluzione automatica delle immagini inline (`cid:`) e blocco predefinito delle immagini remote con pulsante 1-click per caricarle.
  - **Testo semplice** con link cliccabili e copia rapida.
  - **Sorgente grezzo** e cassetto **Intestazioni complete** (RFC 5322).
- **Gestione allegati**:
  - Pannello laterale ridimensionabile con elenco allegati, badge tipo file, dimensione, MIME type e filtro per immagini inline.
  - **Salva** singolo allegato o **Salva tutti** in una cartella (con gestione automatica dei nomi duplicati).
  - **Apri** allegato con l'app predefinita di Windows.
  - **Supporto EML annidati** (es. `postacert.eml` delle PEC), visualizzabili direttamente dentro l'app con ritorno rapido all'email padre.
- **Integrazione Windows**:
  - Pulsante integrato **"Associa .eml"** (registra il percorso dell'eseguibile in `HKCU`, senza privilegi di amministratore).
  - Icona multi-risoluzione ad alto contrasto per Esplora file.
  - Drag & Drop di uno o più file `.eml`, tema chiaro/scuro e scorciatoie (`Ctrl+O`, `Ctrl+Shift+S`, `Ctrl+P`, `Esc`).
  - **Sempre in primo piano (Pin)**: blocca la finestra sopra PDF, DWG o altri documenti mentre consulti l'email.
  - **Apri in client mail**: apre l'email corrente direttamente in Thunderbird (o nel client email predefinito di Windows) per rispondere al volo.
  - **Controllo aggiornamenti integrato**: verifica in background su GitHub Releases all'avvio (attivabile/disattivabile dal pulsante **Impostazioni ⚙️**) con notifica discreta e pulsante di download.

## Compilazione da sorgente

### Requisiti
- Rust (toolchain `stable-x86_64-pc-windows-gnu` configurata in `rust-toolchain.toml` + `dlltool`/`windres` da MSYS2 `ucrt64`, oppure Visual Studio C++ Build Tools con toolchain MSVC).
- Windows 10/11 con Microsoft Edge WebView2 Runtime.

### Build & Test

```powershell
# Esegui i test unitari
cargo test

# Compila l'eseguibile release standalone in target\release\mc-eml-viewer.exe e dist\mc-eml-viewer.exe
powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

### Prova rapida sul file di esempio

```powershell
.\dist\mc-eml-viewer.exe .\samples\esempio.eml
```

## Licenza

Distribuito con licenza [MIT](LICENSE) — © 2026 [Marco Campana](https://marcocampana.net).
