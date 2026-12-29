[Setup]
AppId=com.genmuon.genmubot.personal
AppName=Genmubot Personal
AppVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Genmubot Personal
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
SetupIconFile=..\client-rune\assets\genmubot.ico
UninstallDisplayIcon={app}\GenmubotRune.exe
CloseApplications=no
LicenseFile=..\LICENSE

[Files]
Source: "{#SourceFolder}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\Genmubot Personal"; Filename: "{app}\GenmubotRune.exe"; AppUserModelID: "com.genmuon.genmubot"
