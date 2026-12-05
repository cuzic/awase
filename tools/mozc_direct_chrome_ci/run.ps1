# 1 回限りの検証(ADR-293 11節1番): Mozc Readable フォーク(exp/direct-actuation-channel)を入れ、
# awase(direct actuation 有効)を起動して、本物の Chrome で dachrome.py drive を回す。
param([Parameter(Mandatory)][ValidateSet('switch', 'blur')][string]$Mode,
      [Parameter(Mandatory)][string]$Msi,
      [string]$Dist = 'dist',
      [string]$OutDir = 'out',
      [string]$DriveArgs = '')
$ErrorActionPreference = 'Stop'
$Clsid   = '{AFC94560-63DA-488E-9227-B04F3EF34B5B}'
$Profile = '{7D7B9A38-A0A4-4390-9706-509E98A8C791}'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Write-Host '== install Mozc Readable (direct-actuation fork)'
$p = Start-Process msiexec.exe -ArgumentList "/i `"$Msi`" /qn /norestart /l*v `"$OutDir\install.log`"" -Wait -PassThru
Write-Host "msiexec exit code: $($p.ExitCode)"
if ($p.ExitCode -notin 0, 3010) { Get-Content "$OutDir\install.log" -Tail 60; exit 1 }
$l = New-WinUserLanguageList ja-JP
$l[0].InputMethodTips.Clear()
$l[0].InputMethodTips.Add("0411:$Clsid$Profile")
Set-WinUserLanguageList $l -Force

Write-Host '== start awase (mozc_shm_shadow + mozc_direct_actuation)'
$cfg = Join-Path $Dist 'config.toml'
Add-Content -Path $cfg -Value @('', '[keys]', 'ime_off = ["VK_NONCONVERT"]', 'ime_on = ["VK_CONVERT"]',
                                 '', '[diagnostics]', 'mozc_shm_shadow = true', 'mozc_direct_actuation = true')
$env:AWASE_TEST_INJECTION = '1'
$aw = Start-Process -FilePath (Join-Path $Dist 'awase.exe') -WorkingDirectory $Dist -PassThru
Start-Sleep -Seconds 8
if ($aw.HasExited) { Write-Host "awase exited early, code $($aw.ExitCode)"; Get-Content (Join-Path $Dist 'awase.log') -ErrorAction SilentlyContinue | Select-Object -Last 40; exit 1 }

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$events = Join-Path $OutDir 'events.jsonl'
$log = Join-Path $Dist 'awase.log'
Write-Host "== drive ($Mode)"
$argv = @("$here\dachrome.py", 'drive', '--mode', $Mode, '--events', $events, '--work', (Join-Path $OutDir 'work'))
if ($DriveArgs) { $argv += $DriveArgs.Split(' ', [StringSplitOptions]::RemoveEmptyEntries) }
python @argv
$driveExit = $LASTEXITCODE
Start-Sleep -Seconds 3
Stop-Process -Id $aw.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
Copy-Item $log (Join-Path $OutDir 'awase-full.log') -ErrorAction SilentlyContinue
Select-String -Path $log -Pattern '\[mozc-direct\]|outcome=|FocusChange' | ForEach-Object { $_.Line } | Set-Content (Join-Path $OutDir 'mozc-direct.log') -Encoding utf8
Remove-Item -Recurse -Force (Join-Path $OutDir 'work\chrome-profile') -ErrorAction SilentlyContinue
Write-Host '== analyze'
python "$here\dachrome.py" analyze --awase-log $log --events $events --summary-json (Join-Path $OutDir 'summary.json')
if ($driveExit -ne 0) { exit $driveExit }
exit $LASTEXITCODE
