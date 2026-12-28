# A signed identity package for the current-user installer. The executable,
# DLL and logo stay in the installation folder, outside the sparse package.
# https://learn.microsoft.com/windows/apps/desktop/modernize/grant-identity-to-nonpackaged-apps
param([Parameter(Mandatory)][string] $Target)
$ErrorActionPreference = 'Stop'
$architecture = switch ($Target) {
    'x86_64-pc-windows-msvc' { 'x64' }
    'aarch64-pc-windows-msvc' { 'arm64' }
    default { throw "Unknown Explorer architecture for $Target" }
}

$root = Resolve-Path "$PSScriptRoot/../.."
$desktop = Join-Path $root 'apps/desktop'
$generated = Join-Path $desktop 'src-tauri/generated'
$binaries = Join-Path $desktop 'src-tauri/binaries'
$package = Join-Path $generated 'explorer'
New-Item -ItemType Directory -Path $package -Force | Out-Null
$version = (Get-Content "$desktop/package.json" -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid package version $version" }
$certificate = Get-Item "Cert:\CurrentUser\My\$env:BABYDEER_THUMBPRINT"
$publisher = [Security.SecurityElement]::Escape($certificate.Subject)
# The SDK tools must run on the build host. They may differ from the
# architecture of the DLL in a cross build.
$machine = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
$tools = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Directory |
    Where-Object Name -Match '^10\.0\.\d+\.\d+$' |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object {
        Join-Path $_.FullName $machine
        if ($machine -ne 'x64') { Join-Path $_.FullName 'x64' }
    } |
    Where-Object { (Test-Path "$_\makeappx.exe") -and (Test-Path "$_\signtool.exe") } |
    Select-Object -First 1
if (!$tools) { throw 'The Windows SDK with MakeAppx and SignTool is required.' }

# Match the application's side-by-side manifest and the package identity.
$name = 'io.github.gcjjyy.BabyDeer.Explorer'
$identity = "<msix xmlns='urn:schemas-microsoft-com:msix.v1' publisher='$publisher' packageName='$name' applicationId='BabyDeer'/>"
Set-Content -Path "$generated/explorer-identity.xml" -Value $identity -Encoding utf8NoBOM

$clsid = '41952ce9-2795-40ed-9135-1b9e6f07882b'
$manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10"
  xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
  xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap10 com desktop4 desktop5 rescap">
  <Identity Name="$name" Publisher="$publisher" Version="1.$version" ProcessorArchitecture="$architecture" />
  <Properties>
    <DisplayName>Baby Deer</DisplayName>
    <PublisherDisplayName>Baby Deer</PublisherDisplayName>
    <Logo>BabyDeerExplorer.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources><Resource Language="en-US" /></Resources>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Applications>
    <Application Id="BabyDeer" Executable="babydeer-gui.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="Baby Deer" Description="Baby Deer" BackgroundColor="transparent"
        Square150x150Logo="BabyDeerExplorer.png" Square44x44Logo="BabyDeerExplorer.png" />
      <Extensions>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="Baby Deer">
              <com:Class Id="$clsid" Path="BabyDeerExplorer.dll" ThreadingModel="STA" />
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
            <desktop5:ItemType Type="*"><desktop5:Verb Id="BabyDeerFiles" Clsid="$clsid" /></desktop5:ItemType>
            <desktop5:ItemType Type="Directory"><desktop5:Verb Id="BabyDeerFolders" Clsid="$clsid" /></desktop5:ItemType>
          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
      </Extensions>
    </Application>
  </Applications>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
  </Capabilities>
</Package>
"@
Set-Content -Path "$package/AppxManifest.xml" -Value $manifest -Encoding utf8NoBOM
$msix = Join-Path $binaries 'BabyDeerExplorer.msix'
& "$tools\makeappx.exe" pack /o /d $package /nv /p $msix
if ($LASTEXITCODE) { throw "MakeAppx failed ($LASTEXITCODE)" }
& "$tools\signtool.exe" sign /sha1 $certificate.Thumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $msix
if ($LASTEXITCODE) { throw "Signing the Explorer package failed ($LASTEXITCODE)" }
