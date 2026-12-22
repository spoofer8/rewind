[Setup]
AppId=Rewind.Desktop
AppName=Rewind
AppVersion={#Version}
AppPublisher=Rewind
DefaultDirName={localappdata}\Programs\Rewind
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
DisableProgramGroupPage=yes
SetupIconFile=..\src\rewind.ico
UninstallDisplayIcon={app}\rewind.exe
OutputDir=..\target\dist
OutputBaseFilename=Rewind-Setup-x64
Compression=lzma2/fast
SolidCompression=yes
AppMutex=RewindBackground
CloseApplications=no
ChangesAssociations=yes

[Files]
Source: "..\target\bundle\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\Rewind"; Filename: "{app}\rewind.exe"; WorkingDir: "{app}"; IconFilename: "{app}\rewind.ico"; AppUserModelID: "Rewind.Desktop"

[Run]
Filename: "{app}\rewind.exe"; Description: "Launch Rewind"; Flags: postinstall nowait skipifsilent

[Code]
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Value: String;
begin
  if (Step = usUninstall) and RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rewind', Value) then
    if CompareText(Value, ExpandConstant('"{app}\rewind.exe" --background')) = 0 then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rewind');
end;
