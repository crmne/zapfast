# Installs, updates and removes whatsappRust's Windows packages on a CI runner,
# with stand-in program files: the Inno Setup installer, the MSI
# taking it over (as the updater runs it, and by hand), an MSI update,
# uninstalling with whatsappRust running and then without, and the whatsapp: links
# the MSI registers, or leaves to another program.
#
#   pwsh packaging/windows/test-installer.ps1
#
# Needs Inno Setup 6, WiX 5 with WixToolset.Util.wixext, Ruby, and an
# administrator for the machine-wide whatsapp: case. Run from the repository
# root. Changes the current user's whatsappRust install.

$ErrorActionPreference = "Stop"
$root = Join-Path $env:RUNNER_TEMP "whatsappRust-installer-test"
Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
New-Item -ItemType Directory $root | Out-Null

$innoKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{F2512314-384A-4002-9933-AB840FD01639}_is1"
$startMenu = Join-Path ([Environment]::GetFolderPath("Programs")) "whatsappRust.lnk"
$desktop = Join-Path ([Environment]::GetFolderPath("Desktop")) "whatsappRust.lnk"
$defaultFolder = Join-Path $env:LOCALAPPDATA "Programs\whatsappRust"

# A whatsapp: registration this machine already has, for the user or for all
# users, is set aside while the test runs and put back when it ends, passing
# or failing (not when it is interrupted).
$registrations = "HKCU\Software\Classes\whatsapp", "HKLM\Software\Classes\whatsapp"
$cleared = [System.Collections.Generic.List[string]]::new()
function Saved($key) {
  Join-Path $root "$($key.Split('\')[0])-whatsapp.reg"
}
# Removes what the test registered in a cleared place, and puts back what was
# there before. Returns what it could not do.
function Restore {
  foreach ($key in $cleared) {
    reg delete $key /f 2>$null | Out-Null
    reg query $key 2>$null | Out-Null
    if ($LASTEXITCODE -eq 0) {
      "could not remove $key; what was there before is saved in $(Saved $key)"
      continue
    }
    if (Test-Path (Saved $key)) {
      reg import (Saved $key) 2>$null | Out-Null
      if ($LASTEXITCODE -ne 0) { "could not put back $key from $(Saved $key)" }
    }
  }
}
# A failing run reports its own error; what Restore could not do is a warning.
trap { Restore | ForEach-Object { Write-Warning $_ }; break }
foreach ($key in $registrations) {
  reg query $key 2>$null | Out-Null
  if ($LASTEXITCODE -eq 0) {
    reg export $key (Saved $key) /y | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "could not save $key" }
    reg delete $key /f | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "could not set aside $key" }
  }
  $cleared.Add($key)
}

function Check($condition, $what) {
  if (-not $condition) { throw "FAILED: $what" }
  Write-Host "ok: $what"
}

# Program files without a version resource, dated before their install as a
# release build is, which is what keeps Windows Installer from replacing them
# unless the package says to.
function Payload($version) {
  $dir = Join-Path $root "payload-$version"
  New-Item -ItemType Directory -Force $dir | Out-Null
  Set-Content -NoNewline -Path (Join-Path $dir "whatsappRust.exe") -Value "whatsappRust.exe $version"
  Copy-Item README.md, LICENSE, THIRD-PARTY-NOTICES.md, packaging\windows\whatsapprust-installer.txt $dir
  Get-ChildItem $dir | ForEach-Object { $_.LastWriteTime = (Get-Date).AddDays(-30) }
  $dir
}

function Inno($version, $arguments) {
  $iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
  if (-not $iscc) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
  $binary = Join-Path (Payload "inno-$version") "whatsappRust.exe"
  & $iscc /Q "/DVersion=$version" /DArch=x86_64 "/DBinary=$binary" `
    "/DOutputDir=$root" packaging\windows\whatsappRust.iss
  if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
  $setup = Join-Path $root "whatsappRust-v$version-x86_64-pc-windows-msvc-setup.exe"
  $process = Start-Process $setup -ArgumentList $arguments -Wait -PassThru
  Check ($process.ExitCode -eq 0) "Inno Setup $version installs"
}

function Msi($version, $arch = "x64") {
  $package = Join-Path $root "whatsappRust-$version-$arch.msi"
  ruby packaging\windows\msi.rb (Payload "msi-$version-$arch") $package $version $arch | Out-Host
  if ($LASTEXITCODE -ne 0) { throw "MSI build failed" }
  $package
}

function Msiexec($arguments) {
  $log = Join-Path $root "msiexec-$([guid]::NewGuid()).log"
  $script:lastLog = $log
  $process = Start-Process msiexec.exe -ArgumentList "$arguments /l*v `"$log`"" -Wait -PassThru
  if ($process.ExitCode -notin 0, 3010) {
    Get-Content $log -Tail 60 -ErrorAction SilentlyContinue | Write-Host
  }
  $process.ExitCode
}

function Program($folder) {
  Get-Content -Raw (Join-Path $folder "whatsappRust.exe")
}

$links = "HKCU:\Software\Classes\whatsapp"

# What a whatsapp: link runs, or nothing when no program is registered for it.
function WhatsAppLink {
  if (-not (Test-Path $links)) { return $null }
  if ($null -eq (Get-ItemProperty $links -Name "URL Protocol" -ErrorAction SilentlyContinue)) { return $null }
  $command = Join-Path $links "shell\open\command"
  if (-not (Test-Path $command)) { return $null }
  (Get-Item $command).GetValue("")
}

function Opens($folder) {
  "`"$(Join-Path $folder "whatsappRust.exe")`" `"%1`""
}

# What Settings > Apps lists for whatsappRust: the MSI installs Windows Installer
# knows by whatsappRust's UpgradeCode, and the Inno Setup entry.
function Entries {
  $installer = New-Object -ComObject WindowsInstaller.Installer
  $products = $installer.GetType().InvokeMember("RelatedProducts", "GetProperty", $null, $installer,
    @("{AC7FEAEC-54FA-4A71-95A5-532EE484B6A9}"))
  $count = @($products).Count
  if (Test-Path $innoKey) { $count += 1 }
  $count
}

# 1. The Inno Setup installer, with its desktop shortcut.
Inno "0.18.0" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /TASKS=desktopicon"
Check (Test-Path (Join-Path $defaultFolder "unins000.exe")) "Inno installs its uninstaller"
Check (Test-Path $innoKey) "Inno registers in Settings > Apps"
Check (Test-Path $desktop) "Inno makes the desktop shortcut"
Check (Test-Path (Join-Path $defaultFolder "fastsapp.exe")) "Inno keeps the copy for old updaters"

# 2. The MSI, run the way the updater runs it.
$v1 = Msi "0.18.1"
$code = Msiexec "/i `"$v1`" /qn /norestart INSTALLFOLDER=`"$defaultFolder`""
Check ($code -in 0, 3010) "the MSI takes over the Inno install ($code)"
Check ((Program $defaultFolder) -eq "whatsappRust.exe msi-0.18.1-x64") "the program is replaced"
Check (Test-Path (Join-Path $defaultFolder "whatsapprust-installer.txt")) "the installer marker is in place"
Check (-not (Test-Path (Join-Path $defaultFolder "unins000.exe"))) "Inno's uninstaller is gone"
Check (-not (Test-Path (Join-Path $defaultFolder "unins000.dat"))) "Inno's uninstall log is gone"
Check (-not (Test-Path $innoKey)) "Inno's Settings > Apps entry is gone"
Check (-not (Test-Path (Join-Path $defaultFolder "fastsapp.exe"))) "the copy kept for old updaters is gone"
Check ((Entries) -eq 1) "Settings > Apps lists whatsappRust once"
Check (Test-Path $startMenu) "the Start menu shortcut is there"
Check (Test-Path $desktop) "the desktop shortcut is kept"
Check ((WhatsAppLink) -eq (Opens $defaultFolder)) "whatsapp: links open whatsappRust"

# 3. An MSI update run by hand finds the install on its own.
$v2 = Msi "0.18.2"
$code = Msiexec "/i `"$v2`" /qn /norestart"
Check ($code -in 0, 3010) "the next MSI updates in place ($code)"
Check ((Program $defaultFolder) -eq "whatsappRust.exe msi-0.18.2-x64") "the program is the new one"
Check ((Entries) -eq 1) "Settings > Apps still lists whatsappRust once"
Check (Test-Path $desktop) "the desktop shortcut survives the update"
Check ((WhatsAppLink) -eq (Opens $defaultFolder)) "whatsapp: links still open whatsappRust after the update"

# 4. Uninstalling while whatsappRust runs is refused, untouched.
$fake = Join-Path $root "running"
New-Item -ItemType Directory $fake | Out-Null
Copy-Item "$env:SystemRoot\System32\PING.EXE" (Join-Path $fake "whatsappRust.exe")
$running = Start-Process (Join-Path $fake "whatsappRust.exe") -ArgumentList "-n 600 127.0.0.1" -PassThru -WindowStyle Hidden
try {
  $code = Msiexec "/x `"$v2`" /qn /norestart"
  Check ($code -ne 0 -and $code -ne 3010) "uninstalling while whatsappRust runs is refused ($code)"
  Check (Select-String -Quiet -Encoding unicode "whatsappRust is running" $script:lastLog) "by the check for a running whatsappRust"
  Check ((Program $defaultFolder) -eq "whatsappRust.exe msi-0.18.2-x64") "nothing was removed"
} finally {
  Stop-Process -Id $running.Id -Force
}

# 5. Uninstalling once it has quit removes everything.
$code = Msiexec "/x `"$v2`" /qn /norestart"
Check ($code -in 0, 3010) "uninstalling removes whatsappRust ($code)"
Check (-not (Test-Path $defaultFolder)) "the program folder is gone"
Check (-not (Test-Path $startMenu)) "the Start menu shortcut is gone"
Check (-not (Test-Path $desktop)) "the desktop shortcut is gone"
Check ((Entries) -eq 0) "Settings > Apps no longer lists whatsappRust"
Check ($null -eq (WhatsAppLink)) "whatsapp: links no longer run the removed program"
Check (-not (Test-Path $links)) "their registration is gone"

# 6. An Inno install in a folder of its own, taken over by an MSI run by hand.
$custom = Join-Path $env:LOCALAPPDATA "whatsappRust Elsewhere"
Inno "0.18.0" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER `"/DIR=$custom`""
$code = Msiexec "/i `"$v1`" /qn /norestart"
Check ($code -in 0, 3010) "a hand-run MSI takes over the Inno install ($code)"
Check ((Program $custom) -eq "whatsappRust.exe msi-0.18.1-x64") "it installs into Inno's folder"
Check (-not (Test-Path $defaultFolder)) "and not into the default one"
Check (-not (Test-Path $desktop)) "no desktop shortcut appears that Inno did not make"
Check ((WhatsAppLink) -eq (Opens $custom)) "whatsapp: links open the copy in that folder"
$code = Msiexec "/x `"$v1`" /qn /norestart"
Check ($code -in 0, 3010) "and uninstalls ($code)"
Check (-not (Test-Path $custom)) "leaving no folder behind"
Check ($null -eq (WhatsAppLink)) "nor a link to it"

# 7. Another program's whatsapp: links stay its own through an install and
# an uninstall: registered for the user or the whole machine, under a default
# verb other than open, or by a program whose name contains whatsappRust.exe.
$other = "`"C:\Other\WhatsApp.exe`" `"%1`""
$machineLinks = "HKLM:\Software\Classes\whatsapp"
$registered = @(
  @{ Where = "for the user"; Key = $links; Verb = "open"; Command = $other },
  @{ Where = "for the whole machine"; Key = $machineLinks; Verb = "open"; Command = $other },
  @{ Where = "under another default verb"; Key = $machineLinks; Verb = "launch"; Command = $other },
  @{ Where = "by a program named like whatsappRust"; Key = $links; Verb = "open"
     Command = "`"C:\Other\whatsappRust.exe-helper.exe`" `"%1`"" }
)
foreach ($handler in $registered) {
  $command = Join-Path $handler.Key "shell\$($handler.Verb)\command"
  New-Item -Force $command -Value $handler.Command | Out-Null
  New-ItemProperty -Force $handler.Key -Name "URL Protocol" -Value "" | Out-Null
  if ($handler.Verb -ne "open") { Set-Item (Join-Path $handler.Key "shell") -Value $handler.Verb }
  try {
    $code = Msiexec "/i `"$v2`" /qn /norestart"
    Check ($code -in 0, 3010) "whatsappRust installs beside links registered $($handler.Where) ($code)"
    Check ((Get-Item $command).GetValue("") -eq $handler.Command) "they still run the other program"
    if ($handler.Key -ne $links) { Check (-not (Test-Path $links)) "and whatsappRust registers nothing over them" }
    $code = Msiexec "/x `"$v2`" /qn /norestart"
    Check ($code -in 0, 3010) "and uninstalls ($code)"
    Check ((Get-Item $command).GetValue("") -eq $handler.Command) "leaving them in place"
  } finally {
    Remove-Item -Recurse -Force $handler.Key
  }
}

# 8. The Windows on ARM package builds.
Msi "0.18.1" "arm64" | Out-Null
Check $true "the arm64 MSI builds"

# A passing run fails if the machine is not left as it was found.
$unrestored = @(Restore)
$unrestored | ForEach-Object { Write-Host "FAILED: $_" }
if ($unrestored.Count -gt 0) { exit 1 }
