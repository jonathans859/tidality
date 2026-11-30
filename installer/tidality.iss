; Tidality's installer. `cargo xtask package` fills in the @NAME@ values and compiles it
; with Inno Setup into target\dist\tidality_setup.exe.
;
; It installs for the current user only, into %LOCALAPPDATA%\Programs\Tidality, so neither
; installing nor the updater's silent reinstall (ship-shape runs it with /silent) asks for
; administrator rights. The uninstaller it leaves beside tidality.exe is how the app knows
; it's installed rather than portable, and keeps its settings in %APPDATA%\Tidality.

[Setup]
AppId={{CFC8154C-3C36-46E3-BC91-411E30E44778}
AppName=Tidality
AppVersion=@PROJECT_VERSION@
AppPublisher=Jonathan Schuster
AppPublisherURL=https://github.com/jonathans859/tidality
AppUpdatesURL=https://github.com/jonathans859/tidality/releases
DefaultDirName={autopf}\Tidality
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir=.
OutputBaseFilename=tidality_setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\tidality.exe
; Ends a copy that won't close rather than failing to replace tidality.exe.
CloseApplications=force
ArchitecturesAllowed=@ARCH_ALLOWED@
ArchitecturesInstallIn64BitMode=@ARCH_MODE@

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "tidallinks"; Description: "Open tidal:// links with Tidality (the TIDAL app opens them otherwise)"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "@RELEASE_DIR@\tidality.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "@ROOT_DIR@\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "@ROOT_DIR@\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Tidality"; Filename: "{app}\tidality.exe"
Name: "{autodesktop}\Tidality"; Filename: "{app}\tidality.exe"; Tasks: desktopicon

[Registry]
; tidal://track/1234 and the like start Tidality with the link; a running copy takes it over.
Root: HKCU; Subkey: "Software\Classes\tidal"; ValueType: string; ValueName: ""; ValueData: "URL:TIDAL link"; Flags: uninsdeletekey; Tasks: tidallinks
Root: HKCU; Subkey: "Software\Classes\tidal"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: tidallinks
Root: HKCU; Subkey: "Software\Classes\tidal\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\tidality.exe"",0"; Tasks: tidallinks
Root: HKCU; Subkey: "Software\Classes\tidal\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\tidality.exe"" ""%1"""; Tasks: tidallinks

[Run]
Filename: "{app}\tidality.exe"; Description: "{cm:LaunchProgram,Tidality}"; Flags: nowait postinstall skipifsilent
