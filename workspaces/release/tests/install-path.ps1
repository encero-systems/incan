# Tests host selection and PATH handling of install-incan.ps1, on registry keys of its own.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File workspaces/release/tests/install-path.ps1
#
# It runs the installer's own host and PATH functions, taken from the script, with the user's and the machine's
# environment keys replaced by scratch keys and the announcement to running programs replaced by a counter. It installs
# nothing, and refuses to run when the functions still name a real key.

$ErrorActionPreference = "Stop"
Set-StrictMode -Version 3.0

$Key = "HKCU:\Software\IncanInstallPathTest-$PID"
$MachineKey = "$Key-machine"
$Names = @(
    "Get-LocalTarget", "Get-ReleasePins",
    "Get-PathKey", "Get-PathWithFirst", "Assert-PathHome", "Publish-Commands", "Get-EarlierIncan", "Write-EarlierIncan"
)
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
$source = $source.Replace("HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment", $MachineKey)
$source = [regex]::Replace($source, '\[Environment\]::SetEnvironmentVariable\(.*?\)', '$script:Announced += 1')
if ($source -match 'HKCU:\\Environment|HKLM|SetEnvironmentVariable|"User"') {
    throw "the functions still name the real environment"
}
$script:Said = @()
function Say([string]$Line) { $script:Said += $Line }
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

# Inspect only the native target and pin lookup. A template with no matching row must refuse this machine.
function Test-HostPins {
    $target = Get-LocalTarget
    Check "the native Windows target" ($target -ceq "x86_64-pc-windows-msvc") $target
    $HostPins = "@release_hosts@"
    $refusal = ""
    try { $null = Get-ReleasePins $target } catch { $refusal = $_.Exception.Message }
    Check "an absent native pin is refused" ($refusal -ceq "no qualified Incan bundle for $target") $refusal

    # These are labels for the eight fields, with no files to install.
    $row = "$target manifest archive archiveHash compiler compilerHash server serverHash"
    $HostPins = "other manifest archive archiveHash compiler compilerHash server serverHash`r`n$row"
    $selected = (Get-ReleasePins $target) -join " "
    Check "choose the native pin by target" ($selected -ceq $row) $selected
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

# Compare the earlier `incan` named for a machine's PATH, and that this PATH stays as it was.
function Test-Earlier([string]$Name, $MachinePath, [string]$Bin, [string]$Expected) {
    if (Test-Path -LiteralPath $MachineKey) { Remove-Item -LiteralPath $MachineKey -Recurse }
    New-Item -Path $MachineKey | Out-Null
    if ($null -ne $MachinePath) {
        New-ItemProperty -LiteralPath $MachineKey -Name "Path" -Value $MachinePath -PropertyType "ExpandString" | Out-Null
    }
    $script:Said = @()
    Write-EarlierIncan $Bin
    $kept = (Get-Item -LiteralPath $MachineKey).GetValue("Path", $null, "DoNotExpandEnvironmentNames")
    $passed = if ($Expected) {
        $script:Said.Count -eq 2 -and $script:Said[0].EndsWith(": $Expected")
    } else {
        $script:Said.Count -eq 0
    }
    Check $Name ($passed -and [string]::Equals($kept, $MachinePath, "Ordinal")) ($script:Said -join " / ")
}

$folders = Join-Path ([IO.Path]::GetTempPath()) "incan-install-path-$PID"
$bin = "C:\Users\someone\.incan\bin"
$sharp = "C:\stra$([char]0xDF)e\bin"
$hyphen = "C:\in$([char]0xAD)can\bin"
$long = "C:\folder\number;" * 400 + "C:\last"
$terminal = $env:Path
$previous = $env:INCAN_INSTALL_PATH_TEST
foreach ($item in $Key, $MachineKey, $folders) {
    if (Test-Path -LiteralPath $item) { throw "scratch location already exists: $item" }
}
Test-HostPins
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

    foreach ($file in "home\incan.exe", "program\incan.exe", "script\incan.cmd", "shell\incan.ps1", "other\incan-lsp.exe") {
        $path = "$folders\$file"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
        [IO.File]::WriteAllText($path, "")
    }
    New-Item -ItemType Directory -Force -Path "$folders\folder\incan.exe" | Out-Null
    $own = "$folders\home"
    $env:INCAN_INSTALL_PATH_TEST = $folders
    Test-Earlier "a machine without a PATH" $null $own ""
    Test-Earlier "no other incan" "$folders\missing;;$folders\other;$folders\folder" $own ""
    Test-Earlier "a program" "$folders\other;$folders\program\;$folders\script" $own "$folders\program\incan.exe"
    Test-Earlier "a command script" "$folders\script;$folders\program" $own "$folders\script\incan.cmd"
    Test-Earlier "a PowerShell script" "$folders\shell" $own "$folders\shell\incan.ps1"
    Test-Earlier "a folder written with a variable" "%INCAN_INSTALL_PATH_TEST%\program" $own "$folders\program\incan.exe"
    Test-Earlier "the home itself comes first" "$folders\HOME\;$folders\program" $own ""
    Test-Earlier "the home comes later" "$folders\program;$own" $own "$folders\program\incan.exe"
    Test-Earlier "entries that name no folder" "bin;C:\a|b;Q:\none;\\.\none" $own ""
    Test-Earlier "a folder in quotes" "`"$folders\program`"" $own "$folders\program\incan.exe"
    Remove-Item -LiteralPath $MachineKey -Recurse
    Check "no key to read" ($null -eq (Get-EarlierIncan $own)) "an incan or an error"
} finally {
    $env:Path = $terminal
    $env:INCAN_INSTALL_PATH_TEST = $previous
    foreach ($made in $Key, $MachineKey, $folders) {
        if (Test-Path -LiteralPath $made) { Remove-Item -LiteralPath $made -Recurse }
    }
}
if ($script:Failures) {
    "$script:Failures failed"
    exit 1
}
"all passed"
