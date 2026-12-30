# Installs musicah on Windows, updates it or removes it. No administrator rights.
#
#   irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/musicah-player/musicah/main/install.ps1))) -Uninstall
#
# It downloads the latest release, checks it and puts it in your user folder. It
# asks before writing settings.
#
# Plain ASCII and Windows PowerShell 5.1 on purpose: it is what every Windows has.

param(
  [switch]$Uninstall,  # remove musicah
  [switch]$Yes,        # ask nothing: only install, update or remove the program
  [switch]$Formats,    # add the rarer audio formats without asking
  [string]$Dir = "$env:LOCALAPPDATA\Programs\musicah",
  [string]$Url = $env:MUSICAH_URL  # where to download from (default: the latest GitHub release)
)

$Repo = 'musicah-player/musicah'

# >>> logo 7-tre-fonti: generated, do not edit by hand
$LogoOrder = 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 10, 12, 13, 14, 15, 16, 17, 18, 19, 9, 11, 10, 12, 13, 14, 15, 16, 17, 18, 19, 9, 11, 10
$LogoFrames = @(
  '                R|                R|                R|                R|                R|                R',
  '    W##R          R|   E_K^^R          R|  E####R          R|   E^^R           R|                R|                R',
  '    W####R        R|    W##^^R        R|  E_###R          R|  E^##^R          R|                R|                R',
  '    W######R      R|    W##^^^^R      R|    W##R          R|  E_###R          R|  E^##^R          R|                R',
  '    W########R    R|    W##^^L^^^W^R    R|    W##R O####R     R|    W##R  O^^R      R|  E_###R          R|  E^##^R          R',
  '    W##########R  R|    W##^^^##^^^R  R|    W##R O_###R     R|   E_K^^R O^##^R     R|  E####R          R|   E^^R           R',
  '    W###########_R|    W##^^^##^^^^^R|    W##R   W##R     R|    W##R O_###R     R|  E_###R O^##^R     R|  E^##^R          R',
  '    W###########_R|    W##^^^##^^M^^^R|    W##R   W##R G####R|    W##R   W##R  G^^R R|  E_###R O_###R     R|  E^##^R O^##^R     R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R G_###R|    W##R  O_L^^R G^##^R|  E_###R O####R     R|  E^##^R  O^^R      R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R   W##R|    W##R   W##R G_###R|  E_###R O_###R G^##^R|  E^##^R O^##^R     R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R   W##R|    W##R   W##R   W##R|  E_###R O_###R G_###R|  E^##^R O^##^R G^##^R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R   W##R|    W##R   W##R  G_M^^R|  E_###R O_###R G####R|  E^##^R O^##^R  G^^R R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R   W##R|   E_K^^R   W##R   W##R|  E####R O_###R G_###R|   E^^R  O^##^R G^##^R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R   W##R|  E_###R   W##R   W##R|  E^##^R O_###R G_###R|       O^##^R G^##^R',
  '    W###########_R|    W##^^^##^^^##R|   E_K^^R   W##R   W##R|  E####R  O_L^^R   W##R|   E^^R  O####R G_###R|        O^^R  G^##^R',
  '    W###########_R|    W##^^^##^^^##R|   E_K^^R   W##R   W##R|  E####R O_###R   W##R|   E^^R  O^##^R G_###R|            G^##^R',
  '    W###########_R|    W##^^^##^^^##R|    W##R  O_L^^R   W##R|  E_###R O####R  G_M^^R|  E^##^R  O^^R  G####R|             G^^R R',
  '    W###########_R|    W##^^^##^^^##R|    W##R  O_L^^R   W##R|   E_K^^R O####R G_###R|  E####R  O^^R  G^##^R|   E^^R           R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R  G_M^^R|    W##R O_###R G####R|  E_###R O^##^R  G^^R R|  E^##^R          R',
  '    W###########_R|    W##^^^##^^^##R|    W##R   W##R  G_M^^R|    W##R  O_L^^R G####R|  E_###R O####R  G^^R R|  E^##^R  O^^R      R'
)
# <<< logo

$Text = @{
  Tagline = 'YouTube Music, SoundCloud and your files, in the terminal'
  System = 'System'; Download = 'Downloading musicah'; Check = 'File verified (SHA-256)'
  Installed = 'Installed'; Updated = 'Updated'; In = 'in'
  Music = 'Where do you keep your music?'; Config = 'Settings in'
  Path = 'Added to your PATH. In other terminals it works from the next time you open them'
  StartNow = 'Start it now?'; Start = 'To start, type'; Yes = '[Y/n]'; No = '[y/N]'
  Keys = '/ search   R reads your music   Space pause   F1 all keys   q quit'
  Rare = 'Rarer formats'; GetRare = 'Downloading the rarer formats'; HasFfmpeg = 'with ffmpeg, which you have'
  AskRare = 'Do you want the rarer audio formats too, such as APE, WavPack, DSD, WMA and DTS? They take 5 MB'
  Removed = 'Removed'; Absent = 'It is not installed here:'
  Data = 'Delete settings, playlists and history too? Downloaded music stays'
  Kept = 'Settings and library are still there: you will find them if you install it again.'
  ErrorSystem = 'A 64-bit Windows 10 or later is needed.'
  ErrorDownload = 'Download failed:'
  ErrorCheck = 'The downloaded file does not match its SHA-256: nothing was installed.'
  ErrorRun = 'The program does not start on this system.'
  ErrorBusy = 'musicah is open: close it and try again.'
  ErrorLocked = 'Another program, maybe the antivirus, is still using the new file. Wait a minute and run the command again.'
}
if ((Get-UICulture).TwoLetterISOLanguageName -eq 'it') {
  $Text = @{
    Tagline = 'YouTube Music, SoundCloud e i tuoi file, nel terminale'
    System = 'Sistema'; Download = 'Scarico musicah'; Check = 'File verificato (SHA-256)'
    Installed = 'Installato'; Updated = 'Aggiornato'; In = 'in'
    Music = 'Dove tieni la tua musica?'; Config = 'Impostazioni in'
    Path = 'Aggiunto al PATH. Negli altri terminali vale dalla prossima volta che li apri'
    StartNow = 'Lo avvio adesso?'; Start = 'Per iniziare scrivi'; Yes = '[S/n]'; No = '[s/N]'
    Keys = '/ cerca   R legge la tua musica   Spazio pausa   F1 tutti i tasti   q esci'
    Rare = 'Formati rari'; GetRare = 'Scarico i formati rari'; HasFfmpeg = 'con ffmpeg, che hai gia'''
    AskRare = 'Vuoi anche i formati audio rari, come APE, WavPack, DSD, WMA e DTS? Sono 5 MB'
    Removed = 'Tolto'; Absent = 'Qui non e'' installato:'
    Data = 'Cancello anche impostazioni, playlist e cronologia? La musica scaricata resta'
    Kept = 'Impostazioni e libreria sono rimaste dove erano: le ritrovi se lo reinstalli.'
    ErrorSystem = 'Serve Windows 10 o successivo, a 64 bit.'
    ErrorDownload = 'Download non riuscito:'
    ErrorCheck = 'Il file scaricato non corrisponde al suo SHA-256: non installo nulla.'
    ErrorRun = 'Su questo sistema il programma non parte.'
    ErrorBusy = 'musicah e'' aperto: chiudilo e riprova.'
    ErrorLocked = 'Un altro programma, forse l''antivirus, sta ancora usando il file nuovo. Aspetta un minuto e rilancia il comando.'
  }
}

$Escape = [string][char]27
$Interactive = [Environment]::UserInteractive -and -not [Console]::IsInputRedirected
$Fancy = $Host.UI.SupportsVirtualTerminal -and -not [Console]::IsOutputRedirected -and -not $env:NO_COLOR

function Write-Line($mark, $color, $text) {
  Write-Host "  $mark " -ForegroundColor $color -NoNewline
  Write-Host $text
}
function Write-Done($text) { Write-Line '+' Green $text }

function Read-Answer($question, $hint) {
  Write-Host '  ? ' -ForegroundColor Cyan -NoNewline
  Write-Host "$question " -NoNewline
  Write-Host "$hint " -ForegroundColor DarkGray -NoNewline
  # Not Read-Host, which adds a colon after the question.
  "$([Console]::ReadLine())".Trim()
}

function Confirm-Answer($question, [bool]$default) {
  if ($Yes -or -not $Interactive) { return $false }
  $answer = Read-Answer $question $(if ($default) { $Text.Yes } else { $Text.No })
  if (-not $answer) { return $default }
  $answer -match '^[ys]'
}

# Blocks and colours of the terminal, from the letters of the frames above.
function Format-Frame($frame) {
  $codes = @{
    R = '0'; W = '0;39'
    E = '0;31'; O = '0;33'; G = '0;32'
    K = '0;39;41'; L = '0;39;43'; M = '0;39;42'
  }
  $drawn = $frame.Replace('#', [string][char]0x2588).Replace('^', [string][char]0x2580).Replace('_', [string][char]0x2584)
  foreach ($code in $codes.GetEnumerator()) {
    $drawn = $drawn.Replace([string]$code.Key, "$Escape[$($code.Value)m")
  }
  $drawn.Replace('|', "`n")
}

function Show-Logo {
  Write-Host
  if ($Fancy) {
    $frames = $LogoFrames | ForEach-Object { Format-Frame $_ }
    $up = "$Escape[$($LogoFrames[0].Split('|').Count)A"
    Write-Host "$Escape[?25l" -NoNewline
    for ($i = 0; $i -lt $LogoOrder.Count; $i++) {
      if ($i) { Write-Host $up -NoNewline }
      Write-Host $frames[$LogoOrder[$i]]
      Start-Sleep -Milliseconds 50
    }
    Write-Host "$Escape[?25h"
  }
  Write-Host '  musicah'
  Write-Host "  $($Text.Tagline)`n" -ForegroundColor DarkGray
}

# An antivirus may hold for a few seconds a program that was just downloaded or
# started: whatever fails is tried again for about ten.
function Wait-Unlocked([scriptblock]$work, [string]$failure) {
  for ($attempt = 1; ; $attempt++) {
    try { return & $work } catch { if ($attempt -ge 20) { throw $failure } }
    Start-Sleep -Milliseconds 500
  }
}

function Get-Version($program) {
  if (-not (Test-Path -LiteralPath $program)) { return '' }
  try { $version = & $program --version 2>$null } catch { return '' }
  if ($LASTEXITCODE) { return '' }
  "$version".Trim()
}

# The user part of PATH, as it is written: its variables are not expanded.
function Edit-UserPath([string]$folder, [bool]$add) {
  $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
  try {
    $old = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $entries = @($old.Split(';') | Where-Object { $_ })
    $present = @($entries | Where-Object { $_.TrimEnd('\') -eq $folder }).Count -gt 0
    if ($present -eq $add) { return $false }
    if ($add) { $entries += $folder } else { $entries = @($entries | Where-Object { $_.TrimEnd('\') -ne $folder }) }
    $key.SetValue('Path', ($entries -join ';'), 'ExpandString')
  } finally { $key.Close() }
  # Setting any variable this way tells the other programs that PATH changed.
  [Environment]::SetEnvironmentVariable('MUSICAH_INSTALL', $null, 'User')
  $true
}

# The first time, asks for the music folder and writes it with the language.
function Set-FirstSettings {
  $config = "$env:APPDATA\musicah\config.toml"
  if ($Yes -or -not $Interactive -or (Test-Path -LiteralPath $config)) { return }
  $music = [Environment]::GetFolderPath('MyMusic')
  if (-not $music) { $music = "$HOME\Music" }
  $answer = Read-Answer $Text.Music "[$music]"
  if ($answer) { $music = $answer.Trim('"') }
  $language = if ((Get-UICulture).TwoLetterISOLanguageName -eq 'it') { 'it' } else { 'en' }
  $lines = "language = `"$language`"`nmusic_dir = `"$($music.Replace('\', '\\').Replace('"', '\"'))`"`n"
  New-Item -ItemType Directory -Force (Split-Path $config) | Out-Null
  [IO.File]::WriteAllText($config, $lines)  # UTF-8 without a mark at the start
  Write-Done "$($Text.Config) $config"
}

# Downloads a program of the release, checks it and puts it in place of the one
# that is there. $accept looks at the new one before, and returns what to say.
function Install-Program([string]$file, [string]$name, [string]$label, [scriptblock]$accept) {
  $program = Join-Path $Dir "$name.exe"
  $new = Join-Path $Dir "$name.new.exe"
  $previous = Join-Path $Dir "$name.old.exe"
  try {
    Write-Host "  ... $label" -ForegroundColor DarkGray -NoNewline
    try {
      Invoke-WebRequest "$Url/$file" -OutFile $new -UseBasicParsing
      Invoke-WebRequest "$Url/$file.sha256" -OutFile "$new.sha256" -UseBasicParsing
    } catch { Write-Host; throw "$($Text.ErrorDownload) $Url/$file $($_.Exception.Message)" }
    Write-Host "`r" -NoNewline
    Write-Done "$label ($([math]::Round((Get-Item -LiteralPath $new).Length / 1MB)) MB)  "

    $want = "$(Get-Content -LiteralPath "$new.sha256" -TotalCount 1)".Split(' ')[0]
    $have = Wait-Unlocked { (Get-FileHash -LiteralPath $new -Algorithm SHA256 -ErrorAction Stop).Hash } $Text.ErrorLocked
    if (-not $want -or $have -ne $want) { throw $Text.ErrorCheck }
    Write-Done $Text.Check

    $message = & $accept $new $program
    # A program that is running can be renamed, not overwritten.
    if (Test-Path -LiteralPath $program) {
      Wait-Unlocked { Move-Item -LiteralPath $program $previous -Force -ErrorAction Stop } $Text.ErrorBusy
    }
    try { Wait-Unlocked { Move-Item -LiteralPath $new $program -Force -ErrorAction Stop } $Text.ErrorLocked }
    catch {
      # Better the version of before than none.
      if (Test-Path -LiteralPath $previous) { Move-Item -LiteralPath $previous $program -Force }
      throw
    }
    Remove-Item -LiteralPath $previous -Force -ErrorAction SilentlyContinue
  } finally {
    Remove-Item -LiteralPath $new, "$new.sha256" -Force -ErrorAction SilentlyContinue
  }
  Write-Done $message
}

# The rarer formats are read by a small ffmpeg, a separate program. Whoever has
# it already gets the new one without a question.
function Install-Formats {
  if (-not $Formats -and -not (Test-Path -LiteralPath (Join-Path $Dir 'musicah-formats.exe'))) {
    if (Get-Command ffmpeg.exe -CommandType Application -ErrorAction SilentlyContinue) {
      Write-Done "$($Text.Rare): $($Text.HasFfmpeg)"
      return
    }
    if (-not (Confirm-Answer $Text.AskRare $false)) { return }
  }
  Install-Program 'musicah-formats-windows-x86_64.exe' 'musicah-formats' $Text.GetRare {
    param($new, $program)
    & $new -version | Out-Null
    if ($LASTEXITCODE) { throw $Text.ErrorRun }
    "$($Text.Rare): $program"
  }
}

function Install-Musicah {
  if (-not [Environment]::Is64BitOperatingSystem -or [Environment]::OSVersion.Version.Major -lt 10) { throw $Text.ErrorSystem }
  Write-Done "$($Text.System): Windows $([Environment]::OSVersion.Version.Build)"

  if (-not $Url) { $Url = "https://github.com/$Repo/releases/latest/download" }
  New-Item -ItemType Directory -Force $Dir | Out-Null
  Install-Program 'musicah-windows-x86_64.exe' 'musicah' $Text.Download {
    param($new, $program)
    $version = Get-Version $new
    if (-not $version) { throw $Text.ErrorRun }
    $old = Get-Version $program
    if ($old -and $old -ne $version) { "$($Text.Updated) $($old -replace '^musicah ') -> $($version -replace '^musicah ') $($Text.In) $Dir" }
    else { "$($Text.Installed) $version $($Text.In) $Dir" }
  }

  if (Edit-UserPath $Dir $true) { Write-Done $Text.Path }
  if ($env:Path.Split(';') -notcontains $Dir) { $env:Path = "$env:Path;$Dir" }
  Set-FirstSettings
  Install-Formats

  Write-Host "`n  $($Text.Start) musicah"
  Write-Host "  $($Text.Keys)`n" -ForegroundColor DarkGray
  if (Confirm-Answer $Text.StartNow $true) { & (Join-Path $Dir 'musicah.exe') }
}

function Uninstall-Musicah {
  $program = Join-Path $Dir 'musicah.exe'
  if (Test-Path -LiteralPath $program) {
    try { Remove-Item -LiteralPath $program -Force } catch { throw $Text.ErrorBusy }
    foreach ($name in 'musicah.old.exe', 'musicah-formats.exe', 'musicah-formats.old.exe') {
      Remove-Item -LiteralPath (Join-Path $Dir $name) -Force -ErrorAction SilentlyContinue
    }
    # Only if nothing else is in there.
    if (-not (Get-ChildItem -LiteralPath $Dir -Force)) { Remove-Item -LiteralPath $Dir }
    Write-Done "$($Text.Removed): $program"
  } else { Write-Host "  $($Text.Absent) $Dir" }
  Edit-UserPath $Dir $false | Out-Null

  $data = @("$env:APPDATA\musicah", "$env:LOCALAPPDATA\musicah" | Where-Object { Test-Path -LiteralPath $_ })
  if (-not $data) { return }
  if (Confirm-Answer $Text.Data $false) {
    foreach ($folder in $data) {
      Remove-Item -LiteralPath $folder -Recurse -Force
      Write-Done "$($Text.Removed): $folder"
    }
  } else { Write-Host "  $($Text.Kept)" }
}

# In a block of its own, so that nothing changes in the terminal it runs in.
& {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'  # the progress bar makes downloads very slow
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  Show-Logo
  try { if ($Uninstall) { Uninstall-Musicah } else { Install-Musicah } }
  catch {
    # Not "exit": it would close the terminal of whoever pasted the command.
    Write-Line 'x' Red $_.Exception.Message
    $global:LASTEXITCODE = 1
  }
}
