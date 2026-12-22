$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
$version = (Get-Item target\release\rewind.exe).VersionInfo.FileVersion
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Missing executable version' }
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -ne "v$version") { throw 'Tag and binary version differ' }

# Reuse only the verified media runtime and license notices, never the old executable.
$work = New-Item -Type Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid()))
$zip = "$work\runtime.zip"
Invoke-WebRequest https://github.com/spoofer8/rewind/releases/download/v0.1.4/rewind-v0.1.4-windows-x64.zip -OutFile $zip
if ((Get-FileHash $zip).Hash -ne 'c4024eec1870c5d6af3f9b46e8231b2cae201a47032eb1966663a475cecd3e20') { throw 'Runtime checksum mismatch' }
Expand-Archive $zip "$work\runtime"
New-Item -ItemType Directory -Path target\bundle,target\dist | Out-Null
foreach ($name in 'libmpv-2.dll','ffmpeg.exe','third-party','THIRD-PARTY.txt') {
    Copy-Item "$work\runtime\$name" target\bundle -Recurse
}
Copy-Item target\release\rewind.exe,src\rewind.ico,README.md target\bundle
Copy-Item docs target\bundle -Recurse
$archive = "target\dist\rewind-v$version-windows-x64.zip"
[IO.Compression.ZipFile]::CreateFromDirectory((Resolve-Path target\bundle).Path, (Join-Path $PWD $archive))
if ((Get-Item $archive).Length -gt 128MB) { throw 'ZIP exceeds the updater limit' }
$compiler = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $compiler)) { throw 'Install Inno Setup 6 first' }
& $compiler /Qp "/DVersion=$version" config\rewind.iss
if ($LASTEXITCODE) { throw 'Inno Setup failed' }
Get-FileHash target\dist\*.exe,target\dist\*.zip | ForEach-Object {
    "$($_.Hash.ToLowerInvariant())  $(Split-Path $_.Path -Leaf)"
} | Set-Content target\dist\SHA256SUMS.txt -Encoding ascii
