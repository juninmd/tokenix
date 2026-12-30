param(
  [Parameter(Mandatory = $true)]
    [ValidateSet("pre")]
  [string]$Phase
)

$ErrorActionPreference = "SilentlyContinue"
# The payload and the answer are UTF-8, not the console code page. Both cross
# this script as bytes. The encoding without a byte order mark is for the pipe to
# the child, which Windows PowerShell opens with the console encoding.
$utf8 = [System.Text.UTF8Encoding]::new($false)
try { [Console]::InputEncoding = $utf8 } catch {}
# Codex names its shell tool "Bash", but on Windows it runs PowerShell.
$env:TOKENIX_HOOK_SHELL = "powershell"
$payload = [System.IO.MemoryStream]::new()
[Console]::OpenStandardInput().CopyTo($payload)
$tokenix = "@TOKENIX_BIN@"
$subcommand = "hook"

$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $tokenix
$psi.Arguments = $subcommand
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.StandardOutputEncoding = $utf8
$psi.StandardErrorEncoding = $utf8

$proc = [System.Diagnostics.Process]::Start($psi)
$payload.WriteTo($proc.StandardInput.BaseStream)
$proc.StandardInput.Close()

$stdoutTask = $proc.StandardOutput.ReadToEndAsync()
$stderrTask = $proc.StandardError.ReadToEndAsync()

if (-not $proc.WaitForExit(10000)) {
  try { $proc.Kill() } catch {}
  exit 0
}

$stdout = $stdoutTask.GetAwaiter().GetResult()
$stderr = $stderrTask.GetAwaiter().GetResult()

if ($proc.ExitCode -eq 2) {
  if (-not [string]::IsNullOrWhiteSpace($stderr)) {
    [Console]::Error.Write($stderr)
  } elseif (-not [string]::IsNullOrWhiteSpace($stdout)) {
    [Console]::Error.Write($stdout)
  }
  exit 2
}

# The answer carries the rewritten command: without it the hook changes nothing.
if ($proc.ExitCode -eq 0 -and -not [string]::IsNullOrWhiteSpace($stdout)) {
  $answer = $utf8.GetBytes($stdout)
  $out = [Console]::OpenStandardOutput()
  $out.Write($answer, 0, $answer.Length)
  $out.Flush()
}

exit 0
