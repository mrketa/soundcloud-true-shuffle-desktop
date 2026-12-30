#ifndef MyAppVersion
  #define MyAppVersion "0.3.0"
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
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "polish"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
english.TaskAutostart=Start automatically with Windows
german.TaskAutostart=Automatisch mit Windows starten
spanish.TaskAutostart=Iniciar automáticamente con Windows
french.TaskAutostart=Démarrer automatiquement avec Windows
brazilianportuguese.TaskAutostart=Iniciar automaticamente com o Windows
portuguese.TaskAutostart=Iniciar automaticamente com o Windows
italian.TaskAutostart=Avvia automaticamente con Windows
polish.TaskAutostart=Uruchamiaj automatycznie z systemem Windows
russian.TaskAutostart=Запускать автоматически вместе с Windows
turkish.TaskAutostart=Windows ile otomatik olarak başlat
japanese.TaskAutostart=Windows 起動時に自動で開始

english.RemoveUserDataPrompt=Do you also want to remove your local settings, listening stats, artwork cache, and downloaded AI DJ Voice models?%n%nYour SoundCloud account and playlists are unaffected.
german.RemoveUserDataPrompt=Möchtest du auch deine lokalen Einstellungen, Hörstatistiken, den Artwork-Cache und heruntergeladene AI-DJ-Voice-Modelle entfernen?%n%nDein SoundCloud-Account und deine Playlists bleiben unberührt.
spanish.RemoveUserDataPrompt=¿También deseas eliminar tu configuración local, estadísticas, caché de portadas y modelos de AI DJ Voice descargados?%n%nTu cuenta y playlists de SoundCloud no se verán afectadas.
french.RemoveUserDataPrompt=Voulez-vous également supprimer vos paramètres locaux, statistiques d'écoute, cache de pochettes et modèles AI DJ Voice téléchargés ?%n%nVotre compte et vos playlists SoundCloud restent intacts.
brazilianportuguese.RemoveUserDataPrompt=Deseja também remover suas configurações locais, estatísticas, cache de capas e modelos de AI DJ Voice baixados?%n%nSua conta e playlists do SoundCloud não serão afetadas.
portuguese.RemoveUserDataPrompt=Pretende também remover as suas definições locais, estatísticas, cache de capas e modelos de AI DJ Voice transferidos?%n%nA sua conta e playlists do SoundCloud não serão afetadas.
italian.RemoveUserDataPrompt=Vuoi rimuovere anche le impostazioni locali, le statistiche di ascolto, la cache delle copertine e i modelli AI DJ Voice scaricati?%n%nIl tuo account e le tue playlist SoundCloud non verranno toccati.
polish.RemoveUserDataPrompt=Czy chcesz również usunąć lokalne ustawienia, statystyki słuchania, pamięć podręczną okładek oraz pobrane modele AI DJ Voice?%n%nTwoje konto i playlisty SoundCloud pozostaną nienaruszone.
russian.RemoveUserDataPrompt=Удалить также локальные настройки, статистику прослушиваний, кэш обложек и загруженные модели AI DJ Voice?%n%nВаш аккаунт и плейлисты SoundCloud не пострадают.
turkish.RemoveUserDataPrompt=Yerel ayarlarınız, dinleme istatistikleriniz, kapak önbelleğiniz ve indirilen AI DJ Voice modelleri de silinsin mi?%n%nSoundCloud hesabınız ve çalma listeleriniz etkilenmez.
japanese.RemoveUserDataPrompt=ローカル設定、再生統計、アートワークキャッシュ、ダウンロード済みの AI DJ Voice モデルも削除しますか？%n%nSoundCloud アカウントとプレイリストには影響しません。

english.WebView2Missing=Microsoft Edge WebView2 Runtime was not detected on this system. Native audio playback works without it, but SoundCloud sign-in and DRM playback require WebView2 Runtime (available from Microsoft).%n%nContinue installation?
german.WebView2Missing=Microsoft Edge WebView2 Runtime wurde auf diesem System nicht gefunden. Natives Audio funktioniert auch ohne, aber SoundCloud-Login und DRM-Wiedergabe benötigen die WebView2 Runtime (kostenlos von Microsoft).%n%nInstallation fortsetzen?
spanish.WebView2Missing=No se detectó Microsoft Edge WebView2 Runtime en este sistema. La reproducción nativa funciona sin él, pero el inicio de sesión de SoundCloud y DRM requieren WebView2 Runtime (disponible en Microsoft).%n%n¿Continuar con la instalación?
french.WebView2Missing=Microsoft Edge WebView2 Runtime n'a pas été détecté sur ce système. La lecture native fonctionne sans, mais la connexion SoundCloud et la lecture DRM nécessitent WebView2 Runtime (disponible chez Microsoft).%n%nPoursuivre l'installation ?
brazilianportuguese.WebView2Missing=O Microsoft Edge WebView2 Runtime não foi detectado neste sistema. A reprodução nativa funciona sem ele, mas o login do SoundCloud e a reprodução DRM exigem o WebView2 Runtime (disponível na Microsoft).%n%nContinuar a instalação?
portuguese.WebView2Missing=O Microsoft Edge WebView2 Runtime não foi detetado neste sistema. A reprodução nativa funciona sem ele, mas o início de sessão no SoundCloud e a reprodução DRM requerem o WebView2 Runtime (disponível na Microsoft).%n%nContinuar a instalação?
italian.WebView2Missing=Microsoft Edge WebView2 Runtime non è stato rilevato su questo sistema. L'audio nativo funziona anche senza, ma l'accesso a SoundCloud e la riproduzione DRM richiedono WebView2 Runtime (disponibile da Microsoft).%n%nContinuare l'installazione?
polish.WebView2Missing=Nie wykryto środowiska Microsoft Edge WebView2 Runtime. Natywne odtwarzanie działa bez niego, ale logowanie do SoundCloud i odtwarzanie DRM wymagają WebView2 Runtime (dostępnego w Microsoft).%n%nKontynuować instalację?
russian.WebView2Missing=Среда выполнения Microsoft Edge WebView2 Runtime не найдена. Нативное аудио работает и без неё, но вход в SoundCloud и воспроизведение DRM требуют WebView2 Runtime (доступно у Microsoft).%n%nПродолжить установку?
turkish.WebView2Missing=Bu sistemde Microsoft Edge WebView2 Runtime algılanamadı. Yerel ses oynatma onsuz çalışır, ancak SoundCloud oturum açma ve DRM oynatma için WebView2 Runtime (Microsoft üzerinden ücretsiz) gerekir.%n%nKuruluma devam edilsin mi?
japanese.WebView2Missing=Microsoft Edge WebView2 Runtime が検出されませんでした。ネイティブ音声再生はそのまま利用できますが、SoundCloud ログインと DRM 再生には WebView2 Runtime (Microsoft 製) が必要です。%n%nインストールを続行しますか？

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
