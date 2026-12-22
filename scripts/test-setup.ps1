# Run only on a disposable hosted runner. Never replace a user's installation.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Requires a hosted runner' }
$app = "$env:LOCALAPPDATA\Programs\Rewind"
$programs = [Environment]::GetFolderPath('Programs')
$link = "$programs\Rewind.lnk"
if ((Test-Path $app) -or (Test-Path $link)) { throw 'Not a clean install' }
function Run-Setup($file) {
    $proc = Start-Process $file -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-' -Wait -PassThru
    if ($proc.ExitCode) { throw "$file exited $($proc.ExitCode)" }
}
foreach ($pass in 'install','reinstall') {
    Run-Setup 'target\dist\Rewind-Setup-x64.exe'
    foreach ($file in 'rewind.exe','rewind.ico','ffmpeg.exe','libmpv-2.dll') {
        if ((Get-FileHash "$app\$file").Hash -ne (Get-FileHash "target\bundle\$file").Hash) { throw "Bad $file" }
    }
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    if ($shortcut.TargetPath -ne "$app\rewind.exe" -or $shortcut.IconLocation.Split(',')[0] -ne "$app\rewind.ico") { throw 'Incorrect shortcut' }
    $item = (New-Object -ComObject Shell.Application).NameSpace($programs).ParseName('Rewind.lnk')
    if ($item.ExtendedProperty('System.AppUserModel.ID') -ne 'Rewind.Desktop') { throw 'Wrong shortcut app ID' }
    Write-Host "$pass verified"
}
Run-Setup "$app\unins000.exe"
if ((Test-Path $link) -or (Test-Path "$app\rewind.exe")) { throw 'Uninstall incomplete' }
