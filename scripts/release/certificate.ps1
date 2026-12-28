param([string] $Executable)
$ErrorActionPreference = 'Stop'
if ($Executable) {
    $certificate = Get-Item "Cert:\CurrentUser\My\$env:BABYDEER_THUMBPRINT"
    $result = Set-AuthenticodeSignature -FilePath $Executable -Certificate $certificate -HashAlgorithm SHA256 -TimestampServer 'http://timestamp.digicert.com'
    if ($result.Status -ne 'Valid') { throw $result.StatusMessage }
} else {
    $path = Join-Path $env:RUNNER_TEMP 'windows.pfx'
    try {
        [IO.File]::WriteAllBytes($path, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
        $password = ConvertTo-SecureString -String $env:WINDOWS_CERTIFICATE_PASSWORD -AsPlainText -Force
        $certificate = Import-PfxCertificate -FilePath $path -CertStoreLocation Cert:\CurrentUser\My -Password $password | Where-Object HasPrivateKey
        if (@($certificate).Count -ne 1) { throw 'Expected one code signing certificate.' }
        "BABYDEER_THUMBPRINT=$($certificate.Thumbprint)" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding utf8
    } finally {
        Remove-Item -LiteralPath $path -ErrorAction SilentlyContinue
    }
}
