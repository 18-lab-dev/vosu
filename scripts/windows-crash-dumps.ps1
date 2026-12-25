[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidateSet('Enable', 'Report', 'Disable')][string]$Action,
    [string]$DumpFolder,
    [string]$SymbolFolder,
    [int]$DumpCount = 10,
    [int]$DumpType = 1
)
# Enables or disables Windows Error Reporting's machine-wide LocalDumps key
# around a native test run, so an access violation or other unhandled crash
# in a `cargo nextest`/`cargo test` test binary leaves a minidump on disk
# instead of only an exit code. The global key is used rather than a
# per-executable one because test binaries get hashed names
# (`plugin_host_native-<hash>.exe`) that change every build.
#
# `-Action Enable` must run in the same PowerShell process that then starts the
# tests. Windows Error Reporting skips a process whose error mode has
# SEM_NOGPFAULTERRORBOX, processes inherit that mode, and GitHub's runner
# starts every step with it set, so Enable also clears it for its own process.
# A plugin host sets the flag again for itself (docs/v2/plugin-abi.md §7.4),
# so the crashes its tests cause on purpose leave no dump.
#
# `-Action Report` prints every thread's stack from each dump, then deletes the
# dump. CI prints stacks instead of uploading dumps because the repository is
# public and a dump holds process memory. It prints no registers, arguments or
# memory. -SymbolFolder is the target's debug directory.
#
# `-Action Enable` is idempotent (safe to call again without a prior
# Disable); `-Action Disable` removes the whole key, so nothing leaks into a
# shared machine's default crash behavior once the caller is done. Used by
# ci.yml's windows-native job (hosted runner, disposed after the job either
# way) and scripts/native-ci.ps1 (the persistent VM, where leaving this set
# would be a real, lasting change — always paired with Disable in a
# try/finally there).
#
# DumpType 1 is a minidump (stacks, handles, loaded-module list): enough to
# symbolize a crash with the matching .exe/.pdb, and small. DumpType 2 (full
# heap memory) is available for a case that needs it, but is not the
# default: it can be large per crash and DumpCount keeps only the last few.
$ErrorActionPreference = 'Stop'
$key = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps'

if ($Action -eq 'Enable') {
    if (-not $DumpFolder) { throw '-DumpFolder is required for -Action Enable.' }
    New-Item -ItemType Directory -Force -Path $DumpFolder | Out-Null
    New-Item -Path $key -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DumpFolder' -PropertyType ExpandString -Value $DumpFolder -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DumpType' -PropertyType DWord -Value $DumpType -Force | Out-Null
    New-ItemProperty -Path $key -Name 'DumpCount' -PropertyType DWord -Value $DumpCount -Force | Out-Null
    Write-Output "WER LocalDumps enabled: $DumpFolder (DumpType=$DumpType, DumpCount=$DumpCount)"
    Add-Type -Namespace Vosu -Name ErrorMode -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern uint GetErrorMode();
[DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode);
'@
    $SEM_NOGPFAULTERRORBOX = 2
    [void][Vosu.ErrorMode]::SetErrorMode([Vosu.ErrorMode]::GetErrorMode() -band (-bnot $SEM_NOGPFAULTERRORBOX))
} elseif ($Action -eq 'Report') {
    if (-not $DumpFolder -or -not $SymbolFolder) { throw '-DumpFolder and -SymbolFolder are required for -Action Report.' }
    $dumps = @(Get-ChildItem $DumpFolder -Filter '*.dmp' -ErrorAction SilentlyContinue)
    if (-not $dumps) {
        Write-Output 'No test process crashed (a test that fails or times out leaves no dump).'
        return
    }
    $cdb = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Debuggers\x64\cdb.exe'
    if (-not (Test-Path $cdb)) { throw "cdb.exe is not installed: $cdb" }
    $symbols = (@('deps', 'examples', 'examples\plugin-host-fixtures') | ForEach-Object { Join-Path $SymbolFolder $_ }) -join ';'
    foreach ($dump in $dumps) {
        Write-Output "=== $($dump.Name)"
        $print = $false
        & $cdb -z $dump.FullName -y $symbols -i $symbols -lines -c '.ecxr; .echo Crashed thread:; kcn 100; .echo All threads:; ~*kcn 100; .echo End of stacks; q' 2>&1 | ForEach-Object {
            if ($_ -eq 'Crashed thread:') { $print = $true }
            if ($_ -eq 'End of stacks') { $print = $false }
            if ($print) { $_ }
        }
        Remove-Item $dump.FullName
    }
} else {
    Remove-Item -Path $key -Recurse -Force -ErrorAction SilentlyContinue
    Write-Output 'WER LocalDumps key removed.'
}
