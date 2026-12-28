#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

#ifndef DirectMlPath
  #define DirectMlPath "..\target\release\DirectML.dll"
#endif

[Setup]
AppId={{8D6B5E3F-2D7E-4D6A-9E3B-45F6C2B8D104}
AppName=SoundCloud True Shuffle Desktop
AppVersion={#MyAppVersion}
AppPublisher=mrketa
AppPublisherURL=https://github.com/mrketa/soundcloud-true-shuffle-desktop
AppSupportURL=https://github.com/mrketa/soundcloud-true-shuffle-desktop/issues
DefaultDirName={localappdata}\Programs\SoundCloud True Shuffle Desktop
DefaultGroupName=SoundCloud True Shuffle Desktop
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=SoundCloud-True-Shuffle-Desktop-v{#MyAppVersion}-win64-setup
SetupIconFile=icon.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\sc-desktop-player.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\sc-desktop-player.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\sc-login-helper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\sc-dj-voice.exe"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(DirectMlPath)
Source: "{#DirectMlPath}"; DestDir: "{app}"; DestName: "DirectML.dll"; Flags: ignoreversion
#endif
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists("..\THIRD_PARTY_NOTICES.md")
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
#endif
Source: "icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\SoundCloud True Shuffle Desktop"; Filename: "{app}\sc-desktop-player.exe"; IconFilename: "{app}\icon.ico"
Name: "{group}\Uninstall SoundCloud True Shuffle Desktop"; Filename: "{uninstallexe}"
Name: "{autodesktop}\SoundCloud True Shuffle Desktop"; Filename: "{app}\sc-desktop-player.exe"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\sc-desktop-player.exe"; Description: "{cm:LaunchProgram,SoundCloud True Shuffle Desktop}"; Flags: nowait postinstall skipifsilent
