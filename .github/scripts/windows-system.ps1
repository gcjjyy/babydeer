# Explorer loads per-user menu handlers in a standard user process. The
# hosted runner's own session runs at high integrity. Only run on a fresh VM.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'The registration test needs a disposable GitHub runner.'
}

cargo build --locked -p babydeer-explorer
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$build = cargo test --locked -p babydeer-platform --test system --no-run --message-format=json
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$test = $build | ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.executable -and $_.target.name -eq 'system' }

$name = 'MenuTest'
$secret = ConvertTo-SecureString ("A9!" + [guid]::NewGuid()) -AsPlainText -Force
$user = New-LocalUser -Name $name -Password $secret
try {
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user
    $account = [pscredential]::new("$env:COMPUTERNAME\$name", $secret)
    $dir = New-Item -Type Directory -Path "$env:ProgramData\BabyDeerTest"
    Copy-Item $test.executable "$dir\system.exe"
    Copy-Item target\debug\babydeer_explorer.dll "$dir\BabyDeerExplorer.dll"
    $temp = New-Item -Type Directory -Path "$dir\temp"
    icacls.exe $temp /grant "MenuTest:(OI)(CI)M"
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $env:TEMP = $env:TMP = $temp.FullName
    $env:BABYDEER_EXPLORER_DLL = "$dir\BabyDeerExplorer.dll"
    $env:BABYDEER_SYSTEM_TESTS = '1'
    $process = Start-Process "$dir\system.exe" -WorkingDirectory $dir.FullName -LoadUserProfile `
        -Credential $account -Wait -PassThru -RedirectStandardOutput "$pwd\menu.log" `
        -RedirectStandardError "$pwd\menu-errors.log"
    Get-Content menu.log, menu-errors.log
    exit $process.ExitCode
} finally {
    Remove-LocalUser -InputObject $user
}
