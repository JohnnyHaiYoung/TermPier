# PowerShell 7. Run from TermPier with an explicitly built integration test.
param([Parameter(Mandatory)][string]$TestBinary)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $TestBinary).Path
if ([IO.Path]::GetFileName($binary) -notmatch '^m2_openssh_keyboard-[a-f0-9]+\.exe$') {
    throw 'Expected the m2_openssh_keyboard test executable'
}
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$fixture = [Diagnostics.ProcessStartInfo]::new('wsl.exe')
$fixture.WorkingDirectory = $root
$fixture.UseShellExecute = $false
$fixture.RedirectStandardInput = $true
$fixture.RedirectStandardOutput = $true
$fixture.CreateNoWindow = $true
foreach ($arg in @('-d','Ubuntu-22.04','-u','root','--','unshare','--mount','--pid','--fork',
    '--mount-proc','--propagation','private','/bin/bash','tests/fixtures/m2_keyboard.sh')) {
    $fixture.ArgumentList.Add($arg)
}
$tokens = 1..2 | ForEach-Object {
    [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(24)).ToLowerInvariant()
}
$service = [Diagnostics.Process]::Start($fixture)
try {
    $service.StandardInput.NewLine = [char]10
    foreach ($value in $tokens) { $service.StandardInput.WriteLine($value) }
    $ready = $service.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(30)).GetAwaiter().GetResult()
    if ($ready -notmatch '^READY (\d+) (SHA256:[a-zA-Z0-9+/]+)$') {
        throw 'Isolated sshd did not become ready'
    }
    $port = $Matches[1]
    $probe = [Diagnostics.ProcessStartInfo]::new($binary)
    $probe.UseShellExecute = $false
    $probe.RedirectStandardInput = $true
    $probe.RedirectStandardOutput = $true
    $probe.CreateNoWindow = $true
    $probe.Arguments = '--ignored --nocapture --exact two_distinct_pam_rounds_then_terminal_io'
    $probe.Environment['TERMPIER_KI_TEST_PORT'] = $port
    $probe.Environment['TERMPIER_KI_TEST_HOSTKEY'] = $Matches[2]
    $test = [Diagnostics.Process]::Start($probe)
    try {
        $out = $test.StandardOutput.ReadToEndAsync()
        foreach ($value in $tokens) { $test.StandardInput.WriteLine($value) }
        $test.StandardInput.Close()
        if (!$test.WaitForExit(40000)) {
            $test.Kill()
            throw 'SSH integration test timed out'
        }
        $report = $out.GetAwaiter().GetResult()
        Write-Output $report
        if ($test.ExitCode -ne 0 -or $report -notmatch 'effective_rounds=2 terminal=opened channel_reply=ok') {
            throw "SSH integration test incomplete, exit $($test.ExitCode)"
        }
    } finally {
        $test.Dispose()
    }
} finally {
    $tokens = $null
    $value = $null
    if (!$service.HasExited) {
        $service.StandardInput.WriteLine('STOP')
        $service.StandardInput.Close()
    }
    if (!$service.WaitForExit(10000)) { throw 'Fixture shutdown unconfirmed' }
    $code = $service.ExitCode
    $service.Dispose()
    if ($code -ne 0) { throw "WSL fixture exit $code" }
    Write-Output 'OpenSSH fixture stopped'
}
