; LumaFiles installer (Inno Setup 6).
;
; Built by .github/workflows/release.yml:
;   ISCC /DAppVersion=0.1.0 /DExeSource=..\target\dist\LumaFiles.exe /DIndexerSource=..\target\dist\luma-files-indexer.exe installer\luma-files.iss
;
; Installs for the current user only (no administrator to install), the way
; per-user app installers do; only the dependencies that need it ask for
; elevation, through Windows' own prompt.
;
; The all-users install mode is deliberately not offered in the wizard: with
; UAC turned off a limited process cannot be elevated by "Run as
; administrator" or by Inno's respawn, so picking "for all users" only ended
; in "you must be logged in as an administrator". The interactive installer
; is therefore always per-user. /ALLUSERS is still honored on a genuinely
; elevated command line, and the in-app updater passes /CURRENTUSER.
;
; What the program needs beyond Windows itself, found by reading its imports:
; - vcruntime140.dll, the Visual C++ runtime. Downloaded from Microsoft and
;   installed when the machine lacks it.
; - mfplat.dll / mfreadwrite.dll, Media Foundation. Windows "N" editions ship
;   without it, and without it the program does not start at all: the Media
;   Feature Pack is added through DISM there.
;
; 7-Zip is not required and not offered here: the app's built-in engines now
; compress and unpack zip/7z/tar/tar.gz, read ISOs and create them through
; Windows' own IMAPI2 component.
;
; The wizard artwork (backgrounds, logo, call-to-action) lives in assets/ and
; is rendered by make_wizard_art.py in the app's own palette.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef ExeSource
  #define ExeSource "..\target\dist\LumaFiles.exe"
#endif
#ifndef IndexerSource
  #define IndexerSource "..\target\dist\luma-files-indexer.exe"
#endif
#ifndef PreviewSource
  #define PreviewSource "..\target\dist\LumaPreview.exe"
#endif
; Everything's SDK DLLs (Everything32/64/ARM/ARM64.dll). The program loads the
; one for its architecture from {app}\dll when the person chooses to reuse the
; index of an installed Everything; without them that choice says so instead.
#ifndef DllSource
  #define DllSource "..\target\dist\dll"
#endif
; HatchZip (MIT OR Apache-2.0, https://github.com/xevrion/hatchzip): the
; bundled archive extractor, so unpacking needs no 7-Zip install. The licence
; files that come with it go along.
#ifndef ToolsSource
  #define ToolsSource "..\target\dist\tools"
#endif

#define AppName "LumaFiles"
#define AppExe "LumaFiles.exe"
#define VcRedistUrl "https://aka.ms/vs/17/release/vc_redist.x64.exe"

[Setup]
AppId={{6B1E4D2A-7C3F-4E8B-9A51-2F0D8C6E4B17}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=LumaFiles
AppPublisherURL=https://github.com/lingchuanbo/luma-files
AppSupportURL=https://github.com/lingchuanbo/luma-files/issues
AppUpdatesURL=https://github.com/lingchuanbo/luma-files/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1903: the program links the system ICU (icuuc.dll), which
; arrived there.
MinVersion=10.0.18362
OutputDir=..\dist
OutputBaseFilename=LumaFiles-Setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
; Follows Windows' light/dark setting like the app itself. The welcome page is
; a custom hero drawn by the Pascal script below; the other pages share the
; same painted backdrop and brand mark.
WizardStyle=modern dynamic windows11 hidebevels
WizardBackColor=#F2F5FA
WizardBackColorDynamicDark=#10161F
WizardBackImageFile=assets\wizard_back_light.png
WizardBackImageFileDynamicDark=assets\wizard_back_dark.png
; Portrait brand panel for the Finished page; the welcome hero hides it.
WizardImageFile=assets\wizard_side_light.png
WizardImageFileDynamicDark=assets\wizard_side_dark.png
WizardSmallImageFile=assets\wizard_small.png
WizardSmallImageFileDynamicDark=assets\wizard_small.png
DisableWelcomePage=no
ShowLanguageDialog=auto
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon\prime-files.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
CloseApplications=yes
RestartApplications=no

; The Chinese file is the community translation shipped with Inno Setup's
; source tree; the other two come with the compiler.
[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"

[CustomMessages]
ptbr.InstallingVc=Instalando o Visual C++ Runtime da Microsoft...
en.InstallingVc=Installing Microsoft's Visual C++ Runtime...
chinesesimplified.InstallingVc=正在安装 Microsoft Visual C++ 运行库…
ptbr.InstallingMedia=Ativando o Media Feature Pack do Windows (pode demorar)...
en.InstallingMedia=Turning on Windows' Media Feature Pack (this can take a while)...
chinesesimplified.InstallingMedia=正在启用 Windows 媒体功能包（可能需要一些时间）…
ptbr.DownloadFailed=Não foi possível baixar %1.%n%n%2%n%nVerifique a internet e tente de novo.
en.DownloadFailed=Could not download %1.%n%n%2%n%nCheck the connection and try again.
chinesesimplified.DownloadFailed=无法下载 %1。%n%n%2%n%n请检查网络连接后重试。
ptbr.MediaRestart=O Media Feature Pack foi ativado. Reinicie o Windows antes de abrir o LumaFiles.
en.MediaRestart=The Media Feature Pack was turned on. Restart Windows before opening LumaFiles.
chinesesimplified.MediaRestart=已启用 Windows 的媒体功能包。请重启 Windows 后再打开 LumaFiles。

; Welcome hero copy. The call-to-action label is painted into the button art
; (wizard_button_*.png); HeroHint is its accessible caption.
ptbr.HeroTagline=Um gerenciador de arquivos moderno e rápido para Windows
en.HeroTagline=A modern, fast file manager for Windows
chinesesimplified.HeroTagline=轻寻文件 · 让浏览、搜索与整理更顺手
ptbr.HeroPath=Instalando em %1
en.HeroPath=Installing to %1
chinesesimplified.HeroPath=将安装到 %1
ptbr.HeroFeature=Compressão (ZIP, 7Z, TAR) e ISO integradas, sem instalar o 7-Zip
en.HeroFeature=Built-in ZIP, 7Z, TAR and ISO tools — no 7-Zip needed
chinesesimplified.HeroFeature=内置压缩（ZIP · 7Z · TAR）与 ISO 工具，无需单独安装 7-Zip
ptbr.HeroHint=Instalar o LumaFiles agora
en.HeroHint=Install LumaFiles now
chinesesimplified.HeroHint=立即安装 LumaFiles

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#ExeSource}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
; Instant indexing's service. Shipped here, installed only when the person
; turns it on in Settings (it copies itself to Program Files then).
Source: "{#IndexerSource}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PreviewSource}"; DestDir: "{app}"; Flags: ignoreversion
; Everything's SDK, read only when the person picks Everything's index in
; Settings › Search. A build without the DLLs installs without them.
Source: "{#DllSource}\*.dll"; DestDir: "{app}\dll"; Flags: ignoreversion skipifsourcedoesntexist
; The bundled extractor (Settings › Files › 解压工具). A build without it falls
; back to an installed 7-Zip, and the setting says so. The GUI, the shell
; completion and the README are left out: only the command line is used, and
; the licence files stay for the code inside it.
Source: "{#ToolsSource}\HatchZip\hatchzip.exe"; DestDir: "{app}\tools\HatchZip"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#ToolsSource}\HatchZip\LICENSE-*.txt"; DestDir: "{app}\tools\HatchZip"; Flags: ignoreversion skipifsourcedoesntexist
; Artwork the welcome page loads at runtime. These stay inside the installer.
Source: "assets\wizard_logo.png"; DestDir: "{tmp}"; Flags: dontcopy
Source: "assets\wizard_badge.png"; DestDir: "{tmp}"; Flags: dontcopy
Source: "assets\wizard_button_zh.png"; DestDir: "{tmp}"; Flags: dontcopy
Source: "assets\wizard_button_en.png"; DestDir: "{tmp}"; Flags: dontcopy
Source: "assets\wizard_button_pt.png"; DestDir: "{tmp}"; Flags: dontcopy

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
; `shellexec` so Windows asks for elevation: these install machine-wide.
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "{cm:InstallingVc}"; Flags: shellexec waituntilterminated; Check: VcRedistDownloaded
Filename: "{sys}\Dism.exe"; Parameters: "/Online /Add-Capability /CapabilityName:Media.MediaFeaturePack~~~~0.0.1.0 /NoRestart"; StatusMsg: "{cm:InstallingMedia}"; Verb: "runas"; Flags: shellexec waituntilterminated runhidden; Check: MediaFoundationMissing; AfterInstall: TellMediaRestart
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent; Check: not MediaFoundationMissing
; An update started from the app's "Atualizar agora" runs silently with
; /RELAUNCH=1: the app closed itself for it, so it is opened again.
Filename: "{app}\{#AppExe}"; Flags: nowait; Check: Relaunch

[UninstallRun]
; The service is machine-wide: removing it asks for elevation, and only when
; it was installed.
Filename: "{app}\luma-files-indexer.exe"; Parameters: "--uninstall"; Verb: "runas"; Flags: shellexec waituntilterminated runhidden; Check: IndexerInstalled; RunOnceId: "RemoveIndexer"

[Code]
var
  DownloadPage: TDownloadWizardPage;
  VcDownloaded: Boolean;
  HeroLogo: TBitmapImage;
  HeroBadge: TBitmapImage;
  HeroTitle: TNewStaticText;
  HeroVersion: TNewStaticText;
  HeroTagline: TNewStaticText;
  HeroPath: TNewStaticText;
  HeroFeature: TNewStaticText;
  HeroButton: TBitmapButton;

// The Visual C++ 2015-2022 runtime registers itself here when installed.
function VcRedistMissing: Boolean;
var
  Installed: Cardinal;
begin
  Result := not (RegQueryDWordValue(HKLM64, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed) and (Installed = 1));
end;

function MediaFoundationMissing: Boolean;
begin
  Result := not FileExists(ExpandConstant('{sys}\mfplat.dll'));
end;

// Any user may read whether a service exists.
function IndexerInstalled: Boolean;
begin
  Result := RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\PrimeFilesIndexer');
end;

function Relaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;

function VcRedistDownloaded: Boolean;
begin
  Result := VcDownloaded;
end;

procedure TellMediaRestart;
begin
  if not WizardSilent then
    MsgBox(CustomMessage('MediaRestart'), mbInformation, MB_OK);
end;

// ---------------------------------------------------------------------------
// Welcome page. The stock Inno welcome text and large image are hidden on
// startup and replaced by a single-column hero in the spirit of Pulse's
// installer: app mark, name and version pill, one line of positioning, an
// amber call-to-action, the default install path and one reassurance line.
// The surrounding pages use the standard wizard controls over the shared
// painted backdrop, in the same graphite/amber (dark) or pale/amber (light)
// palette as the app. Follows the system theme because WizardStyle is dynamic.
// ---------------------------------------------------------------------------

function HeroTextColor(const DarkHex, LightHex: String): TColor;
begin
  if IsDarkInstallMode then
    Result := StrToColor(DarkHex)
  else
    Result := StrToColor(LightHex);
end;

function HeroButtonImage: String;
var
  Lang: String;
begin
  Lang := ActiveLanguage;
  if Lang = 'chinesesimplified' then
    Result := 'wizard_button_zh.png'
  else if Lang = 'ptbr' then
    Result := 'wizard_button_pt.png'
  else
    Result := 'wizard_button_en.png';
end;

procedure HeroButtonClick(Sender: TObject);
begin
  // Advance through the normal wizard flow, so NextButtonClick and page
  // validation behave exactly as they do for the stock button.
  WizardForm.NextButton.OnClick(WizardForm.NextButton);
end;

function MakeHeroText(ACaption: String; AFontName: String; AFontSize: Integer; ABold: Boolean; AColor: TColor): TNewStaticText;
var
  TextLabel: TNewStaticText;
begin
  TextLabel := TNewStaticText.Create(WizardForm.WelcomePage);
  TextLabel.Parent := WizardForm.WelcomePage;
  TextLabel.Caption := ACaption;
  TextLabel.AutoSize := True;
  TextLabel.WordWrap := False;
  // Keep our colours even while a custom dark/light VCL style is active.
  TextLabel.StyleElements := TextLabel.StyleElements - [seFont];
  TextLabel.Font.Name := AFontName;
  TextLabel.Font.Size := AFontSize;
  TextLabel.Font.Color := AColor;
  if ABold then
    TextLabel.Font.Style := [fsBold];
  Result := TextLabel;
end;

// {app} cannot be expanded during InitializeWizard, so the welcome page reads
// the directory edit's value instead. Calling this again on every return to
// wpWelcome keeps the line in step with /DIR and with edits made later.
procedure UpdateHeroPath;
var
  Dir: String;
begin
  if HeroPath = nil then
    Exit;
  Dir := WizardForm.DirEdit.Text;
  if Dir = '' then
    Dir := ExpandConstant('{autopf}\LumaFiles');
  HeroPath.Caption := FmtMessage(CustomMessage('HeroPath'), [Dir]);
  HeroPath.Left := (WizardForm.WelcomePage.ClientWidth - HeroPath.Width) div 2;
end;

procedure CreateWelcomeHero;
var
  PageW, ButtonW, ButtonH, BadgeW, BadgeH: Integer;
  LogoFile, BadgeFile, ButtonFile: String;
begin
  WizardForm.WelcomeLabel1.Visible := False;
  WizardForm.WelcomeLabel2.Visible := False;
  WizardForm.WizardBitmapImage.Visible := False;

  PageW := WizardForm.WelcomePage.ClientWidth;

  LogoFile := ExpandConstant('{tmp}\wizard_logo.png');
  ExtractTemporaryFile('wizard_logo.png');
  HeroLogo := TBitmapImage.Create(WizardForm.WelcomePage);
  HeroLogo.Parent := WizardForm.WelcomePage;
  HeroLogo.BackColor := clNone;
  HeroLogo.Stretch := True;
  HeroLogo.Width := ScaleX(92);
  HeroLogo.Height := ScaleX(92);
  HeroLogo.Left := (PageW - HeroLogo.Width) div 2;
  HeroLogo.Top := ScaleY(44);
  HeroLogo.PngImage.LoadFromFile(LogoFile);

  HeroTitle := MakeHeroText('LumaFiles', 'Segoe UI Semibold', 24, False, HeroTextColor('#F5F7FA', '#1B2430'));
  HeroTitle.Left := (PageW - HeroTitle.Width) div 2;
  HeroTitle.Top := ScaleY(146);

  // Version pill: translucent amber badge behind a small label.
  BadgeW := ScaleX(84);
  BadgeH := ScaleY(24);
  BadgeFile := ExpandConstant('{tmp}\wizard_badge.png');
  ExtractTemporaryFile('wizard_badge.png');
  HeroBadge := TBitmapImage.Create(WizardForm.WelcomePage);
  HeroBadge.Parent := WizardForm.WelcomePage;
  HeroBadge.BackColor := clNone;
  HeroBadge.Stretch := True;
  HeroBadge.Width := BadgeW;
  HeroBadge.Height := BadgeH;
  HeroBadge.Left := (PageW - BadgeW) div 2;
  HeroBadge.Top := ScaleY(191);
  HeroBadge.PngImage.LoadFromFile(BadgeFile);

  HeroVersion := MakeHeroText('v{#SetupSetting("AppVersion")}', 'Segoe UI', 9, False, HeroTextColor('#F0C88D', '#935812'));
  HeroVersion.AutoSize := False;
  HeroVersion.Width := BadgeW;
  HeroVersion.Height := BadgeH;
  HeroVersion.Alignment := taCenter;
  HeroVersion.Left := HeroBadge.Left;
  HeroVersion.Top := HeroBadge.Top + (BadgeH - 17) div 2;

  HeroTagline := MakeHeroText(CustomMessage('HeroTagline'), 'Microsoft YaHei UI', 10, False, HeroTextColor('#A9B4C4', '#58677B'));
  HeroTagline.Left := (PageW - HeroTagline.Width) div 2;
  HeroTagline.Top := ScaleY(225);

  // The amber call-to-action is a bitmap button so it carries the app accent
  // instead of the VCL style's blue. Its label is painted into the per-language
  // PNG; the Caption below is what screen readers and Tab focus see.
  ButtonW := ScaleX(240);
  ButtonH := ScaleY(60);
  ButtonFile := ExpandConstant('{tmp}\' + HeroButtonImage);
  ExtractTemporaryFile(HeroButtonImage);
  HeroButton := TBitmapButton.Create(WizardForm.WelcomePage);
  HeroButton.Parent := WizardForm.WelcomePage;
  HeroButton.AutoSize := False;
  HeroButton.Width := ButtonW;
  HeroButton.Height := ButtonH;
  HeroButton.Stretch := True;
  HeroButton.Left := (PageW - ButtonW) div 2;
  HeroButton.Top := ScaleY(250);
  HeroButton.Caption := CustomMessage('HeroHint');
  HeroButton.Cursor := crHand;
  HeroButton.OnClick := @HeroButtonClick;
  HeroButton.PngImage.LoadFromFile(ButtonFile);

  HeroPath := MakeHeroText('', 'Microsoft YaHei UI', 9, False, HeroTextColor('#98A5B7', '#58677B'));
  HeroPath.Top := ScaleY(324);

  HeroFeature := MakeHeroText(CustomMessage('HeroFeature'), 'Microsoft YaHei UI', 8, False, HeroTextColor('#C9A56F', '#8A5A1F'));
  HeroFeature.Left := (PageW - HeroFeature.Width) div 2;
  HeroFeature.Top := ScaleY(354);
  UpdateHeroPath;
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), SetupMessage(msgPreparingDesc), nil);
  // Silent installs (including the app's in-place update) drive the stock
  // wizard pages unattended; they must keep their buttons and need no hero.
  if not WizardSilent then
    CreateWelcomeHero;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  // The hero carries its own primary action; Inno's button row returns on
  // every regular page and on Update / Finished where it manages itself.
  // Never hide anything in silent mode: Setup walks those pages itself.
  // Cancel stays visible: Inno greys the title-bar close button whenever the
  // Cancel button cannot focus, so hiding it made the wizard unclosable.
  if (not WizardSilent) and (CurPageID = wpWelcome) then
  begin
    WizardForm.BackButton.Visible := False;
    WizardForm.NextButton.Visible := False;
    UpdateHeroPath;
  end;
end;

// Downloads what is missing once the person has confirmed, before any file
// is copied, so a failed download leaves nothing half installed.
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Wanted: Boolean;
begin
  Result := True;
  if CurPageID <> wpReady then
    Exit;

  VcDownloaded := False;
  Wanted := False;
  DownloadPage.Clear;
  if VcRedistMissing then
  begin
    DownloadPage.Add('{#VcRedistUrl}', 'vc_redist.x64.exe', '');
    Wanted := True;
  end;
  if not Wanted then
    Exit;

  DownloadPage.Show;
  try
    try
      DownloadPage.Download;
      VcDownloaded := VcRedistMissing;
    except
      if DownloadPage.AbortedByUser then
        Log('Download aborted by the user.')
      else
        SuppressibleMsgBox(FmtMessage(CustomMessage('DownloadFailed'), ['Visual C++ Runtime', GetExceptionMessage]), mbCriticalError, MB_OK, IDOK);
      Result := False;
    end;
  finally
    DownloadPage.Hide;
  end;
end;

// Gives folders back to Explorer if LumaFiles had been made the default
// file manager (Settings > Explorer), the same entries its "No" removes, so
// nothing is left pointing at a program that is gone.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
  NewWindow: String;
  ResultCode: Integer;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  // Listary's choice lives in its own JSON, which the program edits (and
  // restarts Listary for); the files are still here at this step.
  if not Exec(ExpandConstant('{app}\{#AppExe}'), 'forget-listary', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Log('Could not run forget-listary.')
  else if ResultCode <> 0 then
    Log(Format('forget-listary ended with %d.', [ResultCode]));
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Prime Files');
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\nohrs');
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Drive\shell\nohrs');
  if RegQueryStringValue(HKCU, 'Software\Classes\Directory\shell', '', Value) and (Value = 'nohrs') then
    RegDeleteValue(HKCU, 'Software\Classes\Directory\shell', '');
  if RegQueryStringValue(HKCU, 'Software\Classes\Drive\shell', '', Value) and (Value = 'nohrs') then
    RegDeleteValue(HKCU, 'Software\Classes\Drive\shell', '');
  NewWindow := 'Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow';
  if RegQueryStringValue(HKCU, NewWindow + '\command', '', Value) and (Pos(Lowercase('{#AppExe}'), Lowercase(Value)) > 0) then
    RegDeleteKeyIncludingSubkeys(HKCU, NewWindow);
end;
