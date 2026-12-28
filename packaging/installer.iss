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
AppMutex=Local\SoundCloudTrueShuffleDesktop_SingleInstance
CloseApplications=yes
CloseApplicationsFilter=sc-desktop-player.exe,sc-login-helper.exe,sc-dj-voice.exe
RestartApplications=no
DefaultDirName={localappdata}\Programs\SoundCloud True Shuffle Desktop
DefaultGroupName=SoundCloud True Shuffle Desktop
DisableProgramGroupPage=yes
DisableWelcomePage=no
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=SoundCloud-True-Shuffle-Desktop-v{#MyAppVersion}-win64-setup
SetupIconFile=icon.ico
WizardStyle=modern
WizardResizable=no
WizardImageFile=wizard-sidebar.bmp
WizardSmallImageFile=wizard-small.bmp
WizardImageStretch=yes
ShowLanguageDialog=auto
Compression=lzma2/ultra64
SolidCompression=yes
UninstallDisplayName=SoundCloud True Shuffle Desktop
UninstallDisplayIcon={app}\sc-desktop-player.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
english.TaskAutostart=Start automatically with Windows
german.TaskAutostart=Automatisch mit Windows starten
english.RemoveUserDataPrompt=Do you also want to remove your local settings, listening stats, artwork cache, and downloaded AI DJ Voice models?%n%nYour SoundCloud account and playlists are unaffected.
german.RemoveUserDataPrompt=Möchtest du auch deine lokalen Einstellungen, Hörstatistiken, den Artwork-Cache und heruntergeladene AI-DJ-Voice-Modelle entfernen?%n%nDein SoundCloud-Account und deine Playlists bleiben unberührt.
english.WebView2Missing=Microsoft Edge WebView2 Runtime was not detected on this system. Native audio playback works without it, but SoundCloud sign-in and DRM playback require WebView2 Runtime (available from Microsoft).%n%nContinue installation?
german.WebView2Missing=Microsoft Edge WebView2 Runtime wurde auf diesem System nicht gefunden. Natives Audio funktioniert auch ohne, aber SoundCloud-Login und DRM-Wiedergabe benötigen die WebView2 Runtime (kostenlos von Microsoft).%n%nInstallation fortsetzen?

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:TaskAutostart}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "SoundCloudTrueShuffleDesktop"; ValueData: """{app}\sc-desktop-player.exe"""; Flags: uninsdeletevalue; Tasks: autostart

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

[Code]
function HasWebView2Runtime(): Boolean;
var
  Ver: String;
begin
  Result := False;
  if RegQueryStringValue(
    HKLM,
    'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'pv',
    Ver
  ) and (Ver <> '') and (Ver <> '0.0.0.0') then
  begin
    Result := True;
    Exit;
  end;

  if RegQueryStringValue(
    HKLM,
    'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'pv',
    Ver
  ) and (Ver <> '') and (Ver <> '0.0.0.0') then
  begin
    Result := True;
    Exit;
  end;

  if RegQueryStringValue(
    HKCU,
    'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'pv',
    Ver
  ) and (Ver <> '') and (Ver <> '0.0.0.0') then
  begin
    Result := True;
  end;
end;

function InitializeSetup(): Boolean;
begin
  if WizardSilent or HasWebView2Runtime() then
  begin
    Result := True;
    Exit;
  end;
  Result := MsgBox(ExpandConstant('{cm:WebView2Missing}'), mbInformation, MB_YESNO) = IDYES;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(
      HKCU,
      'Software\Microsoft\Windows\CurrentVersion\Run',
      'SoundCloudTrueShuffleDesktop'
    );
    DataDir := ExpandConstant('{localappdata}\sc-desktop-player');
    if DirExists(DataDir) and (not UninstallSilent) then
    begin
      if MsgBox(
        ExpandConstant('{cm:RemoveUserDataPrompt}'),
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
