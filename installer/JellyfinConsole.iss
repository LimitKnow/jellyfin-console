#ifndef AppVersion
  #error Build with scripts/Build-Installer.ps1 to supply the release version.
#endif

#define AppName "Jellyfin Console"

[Setup]
AppId={{96C1AD49-AA88-49DB-912C-5B74DB01CABF}
AppName={#AppName}
AppVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\JellyfinConsole
DisableDirPage=no
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.17763
AppMutex=Local\JellyfinRustConsole
SetupIconFile=..\assets\JellyfinConsole.ico
UninstallDisplayIcon={app}\JellyfinConsole.exe
OutputDir=..\dist
OutputBaseFilename=JellyfinConsole-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\target\x86_64-pc-windows-msvc\release\jellyfin-console.exe"; DestDir: "{app}"; DestName: "JellyfinConsole.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Jellyfin Console"; Filename: "{app}\JellyfinConsole.exe"
Name: "{userdesktop}\Jellyfin Console"; Filename: "{app}\JellyfinConsole.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\JellyfinConsole.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent; Check: HasWebView2
Filename: "https://developer.microsoft.com/microsoft-edge/webview2/#download-section"; Description: "Open the Microsoft WebView2 Runtime download page"; Flags: shellexec nowait postinstall skipifsilent; Check: not HasWebView2

[UninstallDelete]
Type: files; Name: "{app}\deployment-dir.txt"

[Code]
const
  WebView2Key = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  StartupKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  StartupValue = 'JellyfinConsoleServer';

var
  DeploymentPage: TInputQueryWizardPage;

function HasWebView2: Boolean;
var
  Version: String;
begin
  Result :=
    (RegQueryStringValue(HKLM32, WebView2Key, 'pv', Version) and
      (Version <> '') and (Version <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, WebView2Key, 'pv', Version) and
      (Version <> '') and (Version <> '0.0.0.0'));
end;

procedure BrowseDeployment(Sender: TObject);
var
  Directory: String;
begin
  Directory := Trim(DeploymentPage.Values[0]);
  if Directory = '' then
    Directory := ExpandConstant('{localappdata}');
  if BrowseForFolder('Select the Jellyfin deployment directory', Directory, False) then
    DeploymentPage.Values[0] := Directory;
end;

procedure InitializeWizard;
var
  BrowseButton: TNewButton;
begin
  DeploymentPage := CreateInputQueryPage(wpSelectDir, 'Jellyfin server directory',
    'Select the existing portable server directory (optional).',
    'Select a Jellyfin deployment or the folder containing jellyfin.exe. Leave blank to keep the current selection.');
  DeploymentPage.Add('Jellyfin deployment directory:', False);
  DeploymentPage.Values[0] := ExpandConstant('{param:JELLYFINDIR|}');
  BrowseButton := TNewButton.Create(DeploymentPage);
  BrowseButton.Parent := DeploymentPage.Surface;
  BrowseButton.Caption := SetupMessage(msgButtonBrowse);
  BrowseButton.Width := ScaleX(85);
  BrowseButton.Height := ScaleY(23);
  DeploymentPage.Edits[0].Width := DeploymentPage.Edits[0].Width - BrowseButton.Width - ScaleX(8);
  BrowseButton.Left := DeploymentPage.Edits[0].Left + DeploymentPage.Edits[0].Width + ScaleX(8);
  BrowseButton.Top := DeploymentPage.Edits[0].Top - ScaleY(1);
  BrowseButton.OnClick := @BrowseDeployment;
end;

function HasJellyfinExecutable(Directory: String): Boolean;
begin
  Directory := AddBackslash(Directory);
  Result := FileExists(Directory + 'app\jellyfin\jellyfin.exe') or
    FileExists(Directory + 'jellyfin.exe') or
    FileExists(Directory + 'system\jellyfin.exe') or
    FileExists(Directory + 'jellyfin\jellyfin.exe') or
    FileExists(Directory + 'Server\jellyfin.exe');
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Directory: String;
begin
  Result := True;
  if CurPageID <> DeploymentPage.ID then
    Exit;
  Directory := Trim(DeploymentPage.Values[0]);
  if (Directory <> '') and not HasJellyfinExecutable(Directory) then
  begin
    SuppressibleMsgBox('No jellyfin.exe was found in the selected directory.',
      mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Lines: TArrayOfString;
  SavedSelection: String;
begin
  if (CurStep = ssPostInstall) and (Trim(DeploymentPage.Values[0]) <> '') then
  begin
    SetArrayLength(Lines, 1);
    Lines[0] := ExpandFileName(Trim(DeploymentPage.Values[0]));
    if not SaveStringsToUTF8File(ExpandConstant('{app}\deployment-dir.txt'), Lines, False) then
      RaiseException('Could not save the Jellyfin deployment directory.');
    SavedSelection := ExpandConstant('{localappdata}\JellyfinRustConsole\deployment-dir.txt');
    if FileExists(SavedSelection) and not SaveStringsToUTF8File(SavedSelection, Lines, False) then
      RaiseException('Could not update the existing Jellyfin deployment selection.');
  end;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command, StateDir: String;
begin
  if Step <> usPostUninstall then Exit;
  if RegQueryStringValue(HKCU, StartupKey, StartupValue, Command) and
    (CompareText(Command, '"' + ExpandConstant('{app}\JellyfinConsole.exe') + '" --start-server') = 0) then
    RegDeleteValue(HKCU, StartupKey, StartupValue);

  StateDir := ExpandConstant('{localappdata}\JellyfinRustConsole');
  if UninstallSilent or not DirExists(StateDir) then Exit;
  if SuppressibleMsgBox('Also delete the console settings, sign-in session and WebView2 cache?' + #13#10 +
      StateDir, mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
    if not DelTree(StateDir, True, True, True) then
      SuppressibleMsgBox('Some console settings or cache files could not be removed.', mbError, MB_OK, IDOK);
end;
