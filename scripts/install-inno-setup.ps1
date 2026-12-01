param(
    [Parameter(Mandatory = $true)]
    [string]$Destination
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$version = "6.5.4"
$uninstall = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'
foreach ($key in @("HKCU:\$uninstall", 'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1')) {
    $registration = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
    if ($null -ne $registration -and $registration.DisplayVersion -eq $version) {
        $compiler = Join-Path $registration.InstallLocation 'ISCC.exe'
        if (Test-Path -LiteralPath $compiler) { return $compiler }
    }
}

$download = Join-Path $env:RUNNER_TEMP "innosetup-$version.exe"
$url = "https://github.com/jrsoftware/issrc/releases/download/is-6_5_4/innosetup-$version.exe"
# Published digest for the exact GitHub release asset.
$expectedHash = "fa73bf47a4da250d185d07561c2bfda387e5e20db77e4570004cf6a133cc10b1"
Invoke-WebRequest -Uri $url -OutFile $download
if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $expectedHash) {
    throw "Inno Setup $version SHA-256 mismatch"
}
$process = Start-Process -FilePath $download -ArgumentList @(
    '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER', "/DIR=`"$Destination`""
) -Wait -PassThru
$compiler = Join-Path $Destination 'ISCC.exe'
if ($process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $compiler)) {
    throw "Inno Setup $version installation failed (exit $($process.ExitCode))"
}
return $compiler
