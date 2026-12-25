# Tests how install-incan.ps1 changes the user's PATH, on a registry key of its own.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File workspaces/release/tests/install-path.ps1
#
# It runs the installer's own PATH functions, taken from the script, with the user's environment key replaced by a
# scratch key and the announcement to running programs replaced by a counter. It installs nothing, and refuses to run
# when the functions still name the real key.

$ErrorActionPreference = "Stop"
Set-StrictMode -Version 3.0

$Key = "HKCU:\Software\IncanInstallPathTest-$PID"
$Names = @("Get-PathKey", "Get-PathWithFirst", "Assert-PathHome", "Publish-Commands")
$Installer = Join-Path (Split-Path -Parent $PSScriptRoot) "install-incan.ps1"
$tokens = $null
$errors = $null
$tree = [System.Management.Automation.Language.Parser]::ParseFile($Installer, [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw "install-incan.ps1 does not parse: $($errors[0].Message)" }
$functions = $tree.FindAll({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $Names -contains $node.Name
}, $true)
if (@($functions).Count -ne $Names.Count) { throw "install-incan.ps1 no longer has the functions $Names" }
$source = @($functions | ForEach-Object { $_.Extent.Text }) -join "`n"
$source = $source.Replace("HKCU:\Environment", $Key)
$source = [regex]::Replace($source, '\[Environment\]::SetEnvironmentVariable\(.*?\)', '$script:Announced += 1')
if ($source -match 'HKCU:\\Environment|HKLM|SetEnvironmentVariable|"User"') {
    throw "the functions still name the real environment"
}
function Say([string]$Line) { }
function Fail([string]$Message) { throw [System.InvalidOperationException]::new($Message) }
. ([scriptblock]::Create($source))

$script:Failures = 0
function Check([string]$Name, [bool]$Passed, [string]$Found) {
    if ($Passed) {
        "ok    $Name"
    } else {
        $script:Failures += 1
        "FAIL  $Name`n      found $Found"
    }
}

# Publish `Bin` on a stored value and compare the value, its registry kind, and whether programs were told.
function Test-Publish([string]$Name, $Stored, [string]$Kind, [string]$Bin, [string]$Expected, [string]$ExpectedKind) {
    if (Test-Path -LiteralPath $Key) { Remove-Item -LiteralPath $Key -Recurse }
    New-Item -Path $Key | Out-Null
    if ($null -ne $Stored) {
        New-ItemProperty -LiteralPath $Key -Name "Path" -Value $Stored -PropertyType $Kind | Out-Null
    }
    $script:Announced = 0
    $env:Path = "C:\first;C:\second"
    Publish-Commands $Bin
    $opened = Get-Item -LiteralPath $Key
    $value = $opened.GetValue("Path", "", "DoNotExpandEnvironmentNames")
    $found = "$value [$($opened.GetValueKind('Path'))], announced $script:Announced, this terminal $env:Path"
    $changed = -not [string]::Equals($Expected, [string]$Stored, "Ordinal")
    $passed = [string]::Equals($value, $Expected, "Ordinal") -and
        "$($opened.GetValueKind('Path'))" -eq $ExpectedKind -and
        ($script:Announced -gt 0) -eq $changed -and
        [string]::Equals($env:Path, "$Bin;C:\first;C:\second", "Ordinal")
    Check $Name $passed $found
}

function Test-Home([string]$Name, [string]$IncanHome, [bool]$Accepted) {
    $refusal = ""
    try { Assert-PathHome $IncanHome } catch { $refusal = $_.Exception.Message }
    Check $Name (($refusal -eq "") -eq $Accepted) $refusal
}

$bin = "C:\Users\someone\.incan\bin"
$sharp = "C:\stra$([char]0xDF)e\bin"
$hyphen = "C:\in$([char]0xAD)can\bin"
$long = "C:\folder\number;" * 400 + "C:\last"
$terminal = $env:Path
try {
    Test-Publish "a user without a PATH" $null "String" $bin $bin "ExpandString"
    Test-Publish "an empty PATH" "" "ExpandString" $bin $bin "ExpandString"
    Test-Publish "variables stay variables" "%USERPROFILE%\a;C:\b" "ExpandString" $bin "$bin;%USERPROFILE%\a;C:\b" "ExpandString"
    Test-Publish "the registry kind stays" "C:\a;C:\b" "String" $bin "$bin;C:\a;C:\b" "String"
    Test-Publish "empty entries stay" "C:\a;;C:\b;" "String" $bin "$bin;C:\a;;C:\b;" "String"
    Test-Publish "a second installation changes nothing" "$bin;C:\a;" "String" $bin "$bin;C:\a;" "String"
    Test-Publish "another case and a final separator" "c:\users\SOMEONE\.incan\bin\;C:\a" "String" $bin "c:\users\SOMEONE\.incan\bin\;C:\a" "String"
    Test-Publish "a later entry moves to the front" "C:\a;$bin;C:\b" "String" $bin "$bin;C:\a;C:\b" "String"
    Test-Publish "two entries become one" "$bin;C:\a;$bin\" "String" $bin "$bin;C:\a" "String"
    Test-Publish "an entry written with a variable" "%USERPROFILE%\.incan\bin;C:\a" "ExpandString" "$env:USERPROFILE\.incan\bin" "%USERPROFILE%\.incan\bin;C:\a" "ExpandString"
    Test-Publish "a sharp s is not ss" "$sharp;C:\a" "String" "C:\strasse\bin" "C:\strasse\bin;$sharp;C:\a" "String"
    Test-Publish "a soft hyphen counts" "$hyphen;C:\a" "String" "C:\incan\bin" "C:\incan\bin;$hyphen;C:\a" "String"
    Test-Publish "a PATH of 6,800 characters" $long "ExpandString" $bin "$bin;$long" "ExpandString"
    Test-Home "an ordinary home" "C:\Users\someone\.incan" $true
    Test-Home "a percent sign alone" "C:\100% mine\.incan" $true
    Test-Home "a semicolon" "C:\a;b\.incan" $false
    Test-Home "a variable's name" "C:\%TEMP%\.incan" $false
} finally {
    $env:Path = $terminal
    if (Test-Path -LiteralPath $Key) { Remove-Item -LiteralPath $Key -Recurse }
}
if ($script:Failures) {
    "$script:Failures failed"
    exit 1
}
"all passed"
