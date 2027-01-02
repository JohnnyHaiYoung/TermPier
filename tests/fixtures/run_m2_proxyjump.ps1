# PowerShell 7. Run from TermPier with an explicitly built integration test.
param([Parameter(Mandatory)][string]$TestBinary)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $TestBinary).Path
if ([IO.Path]::GetFileName($binary) -notmatch '^m2_proxyjump-[a-f0-9]+\.exe$') {
    throw 'Expected the m2_proxyjump test executable'
}
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$fixture = [Diagnostics.ProcessStartInfo]::new('wsl.exe')
$fixture.WorkingDirectory = $root
$fixture.UseShellExecute = $false
$fixture.RedirectStandardInput = $true
$fixture.RedirectStandardOutput = $true
$fixture.CreateNoWindow = $true
foreach ($arg in @('-d','Ubuntu-22.04','-u','root','--','unshare','--mount','--pid','--fork',
    '--mount-proc','--propagation','private','/bin/bash','tests/fixtures/m2_proxyjump.sh')) {
    $fixture.ArgumentList.Add($arg)
}
$tokens = 1..3 | ForEach-Object {
    [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(24)).ToLowerInvariant()
}
$service = [Diagnostics.Process]::Start($fixture)
try {
    $service.StandardInput.NewLine = [char]10
    foreach ($value in $tokens) { $service.StandardInput.WriteLine($value) }
    $ready = $service.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(30)).GetAwaiter().GetResult()
    if ($ready -notmatch '^READY( [0-9]+ SHA256:[a-zA-Z0-9+/]+){3}$') {
        throw 'Isolated sshd did not become ready'
    }
    $route = $ready.Substring(6)
    $probe = [Diagnostics.ProcessStartInfo]::new($binary)
    $probe.UseShellExecute = $false
    $probe.RedirectStandardInput = $true
    $probe.RedirectStandardOutput = $true
    $probe.CreateNoWindow = $true
    $probe.Arguments = '--ignored --nocapture --exact openssh_rejects_shortcut_then_allows_two_pinned_jumps'
    $probe.Environment['TERMPIER_JUMP_FIXTURE'] = $route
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
        if ($test.ExitCode -ne 0 -or $report -notmatch 'shortcut=denied pinned=3 terminal=opened channel_reply=ok') {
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
    $counts = $service.StandardOutput.ReadToEnd().Trim().Replace("`r","")
    Write-Output $counts
    $service.Dispose()
    if ($code -ne 0) { throw "WSL fixture exit $code" }
    Write-Output 'OpenSSH fixtures stopped'
    $expected = @(
        'tpedge connections=5 authenticated=4 sessions=0'
        'tpcore connections=3 authenticated=2 sessions=0'
        'tpapp connections=2 authenticated=1 sessions=1'
    ) -join "`n"
    if ($counts -ne $expected) { throw 'Unexpected server-side connection, auth or shell count' }
}
