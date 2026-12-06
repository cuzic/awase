# 1 回限りの検証(BUG-247): GJI を入れ、本物の Edge / Chrome で edgeoff.py drive を回す。
# -Off awase のときだけ awase(既定の config.toml、ime_off = Ctrl+無変換)を起動する。
param([Parameter(Mandatory)][ValidateSet('edge', 'chrome')][string]$Browser,
      [Parameter(Mandatory)][ValidateSet('awase', 'vkimeoff')][string]$Off,
      [string]$Dist = 'dist',
      [string]$OutDir = 'out',
      [int]$Keymap = 2,
      [string]$DriveArgs = '')
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host '== install GJI'
& (Join-Path $here '..\ci\install-gji.ps1')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "== ja-JP + GJI, keymap preset $Keymap"
$tip = '0411:{D5A86FD5-5308-47EA-AD16-9C4EB160EC3C}{773EB24E-CA1D-4B1B-B420-FA985BB0B80D}'
$l = New-WinUserLanguageList ja-JP
$l[0].InputMethodTips.Clear()
$l[0].InputMethodTips.Add($tip)
Set-WinUserLanguageList $l -Force
try { Set-WinDefaultInputMethodOverride -InputTip $tip -ErrorAction Stop } catch { "override FAILED: $($_.Exception.Message)" }
# Mozc Config: field 22 (check_default) = 0、field 41 (session_keymap) = $Keymap(1=ATOK, 2=MS-IME)。e2e-ime.yml と同じ。
$dir = Join-Path $env:USERPROFILE 'AppData\LocalLow\Google\Google Japanese Input'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
[IO.File]::WriteAllBytes((Join-Path $dir 'config1.db'), [byte[]](0xB0, 0x01, 0x00, 0xC8, 0x02, [byte]$Keymap))
Get-Process | Where-Object { $_.Name -match 'googleime|mozc' } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 2
Get-Process ctfmon -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 1
Start-Process ctfmon.exe -ErrorAction SilentlyContinue
Start-Sleep -Seconds 5

# Edge の初回起動の案内を出さない
New-Item -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' -Force | Out-Null
Set-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' -Name HideFirstRunExperience -Value 1 -Type DWord

$aw = $null
if ($Off -eq 'awase') {
  Write-Host '== start awase'
  $env:AWASE_TEST_INJECTION = '1'
  $aw = Start-Process -FilePath (Join-Path $Dist 'awase.exe') -WorkingDirectory $Dist -PassThru
  Start-Sleep -Seconds 8
  if ($aw.HasExited) { Write-Host "awase exited early, code $($aw.ExitCode)"; Get-Content (Join-Path $Dist 'awase.log') -ErrorAction SilentlyContinue | Select-Object -Last 40; exit 1 }
}

$events = Join-Path $OutDir 'events.jsonl'
Write-Host "== drive ($Browser, $Off)"
# プロファイルは成果物の外に置く(ブラウザが掴んだままだと upload-artifact が EBUSY で落ちる)
$work = Join-Path $env:RUNNER_TEMP 'edgeoff-work'
$argv = @("$here\edgeoff.py", 'drive', '--browser', $Browser, '--off', $Off, '--events', $events, '--work', $work)
if ($DriveArgs) { $argv += $DriveArgs.Split(' ', [StringSplitOptions]::RemoveEmptyEntries) }
python @argv
$driveExit = $LASTEXITCODE
Start-Sleep -Seconds 2
if ($aw) {
  Stop-Process -Id $aw.Id -Force -ErrorAction SilentlyContinue
  Start-Sleep -Seconds 1
  Copy-Item (Join-Path $Dist 'awase.log') (Join-Path $OutDir 'awase.log') -ErrorAction SilentlyContinue
}
Get-Process msedge, chrome -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Host '== analyze'
python "$here\edgeoff.py" analyze --events $events --summary-json (Join-Path $OutDir 'summary.json')
if ($driveExit -ne 0) { exit $driveExit }
exit $LASTEXITCODE
