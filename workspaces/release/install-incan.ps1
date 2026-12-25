# Install a qualified Incan bundle on Windows from the pinned release bootstrap.
#
# The Windows counterpart of install-incan.sh, on the same signed host manifest and the same pins. The release workflow
# fills the `@release_...@` fields. It verifies the manifest, the bootstrap `incan.exe`, the archive and `incan-lsp.exe`
# against the pins this file carries, then hands the archive and its signature to `incan.exe toolchain install`, which
# verifies the signature. Windows needs no command links: the home's `bin` folder goes first on the user's `PATH`.
#
# Run it as a file; Windows refuses a downloaded script under its default execution policy:
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1 [-Manifest URL|PATH] [-Target TRIPLE]
#              [-Archive PATH] [-IncanHome PATH] [-DryRun]
#   powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1 -Run incan|incan-lsp [ARGUMENTS...]
#
# The script reads its own arguments, so everything after `-Run NAME` reaches that program as PowerShell hands it
# over, short options included; the help says which `-name:value` forms PowerShell splits first. Text piped into the
# shell runs it with no arguments; `INCAN_HOME` and `INCAN_TOOLCHAIN_MANIFEST` apply.

& {
    param([object[]]$ScriptArguments)

    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"
    Set-StrictMode -Version 3.0

    $Release = "@release_tag@"
    $Signer = "@release_signer@"
    $ReleaseBase = "https://github.com/@release_repository@/releases/download"
    # The release workflow fills these rows. The downloaded manifest supplies no executable data.
    $HostPins = @'
@release_hosts@
'@
    $Usage = @'
Install a qualified Incan bundle using the pinned release bootstrap.

Usage: powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1 [options]
       powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1 -Run incan|incan-lsp [ARGUMENTS...]

  -Manifest URL|PATH   Mirror of this release's pinned host manifest
  -Target TRIPLE       Select a different qualified host for dry-run inspection
  -Archive PATH        Verify and install a local copy of the named archive
  -IncanHome PATH      Installation home (default: INCAN_HOME, or .incan in your user profile)
  -DryRun              Verify and inspect the manifest without installing
  -Run NAME ...        Start incan or incan-lsp from the home, installing first if needed; the rest goes to it
  -Help                Show this help

The home's bin folder is put first on your user PATH, for new terminals and for this one. Windows puts the machine's
PATH before yours, so in new terminals an incan in one of the machine's folders starts instead; the installer names
one it finds and leaves the machine's PATH as it is.

PowerShell itself splits an argument of the form -name:value before this script starts. Under -File, -o:y arrives as
-o and y, and an -o: loses its colon, or disappears when it is the last argument. At a prompt, -o:y arrives as -o:
and y. --o:y, -o=y, /o:y and x:y arrive unchanged. At a prompt, a,b arrives as one argument, a b. Quote such an
argument at a prompt ('-o:y'); under -File from cmd it cannot be protected, so use the program's --name value or
-name=value form there.

An interrupted run (Ctrl+C) under -File ends with exit status 0 in Windows PowerShell 5.1, whatever the script was
doing: do not read success from an interrupted run.
'@

    # The options of one run. `Arguments` holds what follows `-Run NAME`, passed on unchanged.
    $Options = @{
        Manifest = $env:INCAN_TOOLCHAIN_MANIFEST
        Target = ""
        Archive = ""
        IncanHome = $(if ($env:INCAN_HOME) { $env:INCAN_HOME } else { Join-Path $env:USERPROFILE ".incan" })
        DryRun = $false
        Help = $false
        Run = ""
        Arguments = @()
    }

    # A refusal: the message, then exit status 1 from the top.
    function Fail([string]$Message) {
        throw [System.InvalidOperationException]::new($Message)
    }

    # The installer's own lines: standard output, or standard error under `-Run`, where standard output belongs to the
    # started program.
    function Say([string]$Line) {
        if ($Options.Run) {
            [Console]::Error.WriteLine($Line)
        } else {
            [Console]::Out.WriteLine($Line)
        }
    }

    # Reads the script's own arguments. Everything after `-Run NAME` is the program's, whatever it looks like.
    function Read-Options([object[]]$Given) {
        $Given = @($Given)
        $index = 0
        while ($index -lt $Given.Count) {
            $option = [string]$Given[$index]
            $valued = @("-Manifest", "-Target", "-Archive", "-IncanHome", "-Run") | Where-Object { $_ -ieq $option }
            if ($valued) {
                if ($index + 1 -ge $Given.Count -or -not [string]$Given[$index + 1]) {
                    Fail "$option requires a value"
                }
                $value = [string]$Given[$index + 1]
                $index += 2
                if ($valued -eq "-Run") {
                    if ($value -cne "incan" -and $value -cne "incan-lsp") {
                        Fail "unknown toolchain command: $value"
                    }
                    $Options.Run = $value
                    $Options.Arguments = @($Given | Select-Object -Skip $index | ForEach-Object { [string]$_ })
                    return
                }
                $Options[$valued.Substring(1)] = $value
            } elseif ($option -ieq "-DryRun") {
                $Options.DryRun = $true
                $index += 1
            } elseif ($option -ieq "-Help" -or $option -ieq "-h") {
                $Options.Help = $true
                $index += 1
            } else {
                Fail "unknown option: $option"
            }
        }
    }

    function Get-LocalTarget {
        $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
        switch ($arch.ToString()) {
            "X64" { return "x86_64-pc-windows-msvc" }
            default { Fail "no qualified Incan bundle for Windows $arch" }
        }
    }

    function Get-ReleasePins([string]$ForTarget) {
        foreach ($line in $HostPins -split "`r?`n") {
            $fields = $line.Trim() -split "\s+"
            if ($fields.Count -eq 8 -and $fields[0] -eq $ForTarget) {
                return $fields
            }
        }
        Fail "no qualified Incan bundle for $ForTarget"
    }

    function Copy-Asset([string]$Reference, [string]$Destination) {
        if ($Reference -match "^https://") {
            Invoke-WebRequest -UseBasicParsing -MaximumRedirection 5 -Uri $Reference -OutFile $Destination
        } elseif ($Reference -match "^[A-Za-z][A-Za-z0-9+.-]*://" -and $Reference -notmatch "^file://") {
            Fail "only https and local manifests are accepted: $Reference"
        } else {
            $local = if ($Reference -match "^file://") { ([Uri]$Reference).LocalPath } else { $Reference }
            Copy-Item -LiteralPath $local -Destination $Destination
        }
    }

    function Assert-Checksum([string]$Path, [string]$Expected, [string]$Name) {
        $digest = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($digest -ne $Expected) {
            Fail "checksum mismatch for $Name"
        }
    }

    # Replaces `incan-lsp.exe`, which an editor may hold open: Windows renames a running program but does not replace
    # it. The installed copy is renamed aside and the new one moved in; if that move fails the old one is moved back,
    # so a language server is always in place. The old copy is removed when nothing holds it, here or at the next
    # installation.
    function Publish-LanguageServer([string]$Staged, [string]$BinDir) {
        $installed = Join-Path $BinDir "incan-lsp.exe"
        $leftovers = Get-ChildItem -LiteralPath $BinDir -Filter "incan-lsp.exe.old-*" -ErrorAction SilentlyContinue
        foreach ($old in $leftovers) {
            Remove-Item -LiteralPath $old.FullName -Force -ErrorAction SilentlyContinue
        }
        if (-not (Test-Path -LiteralPath $installed)) {
            Move-Item -LiteralPath $Staged -Destination $installed
            return
        }
        $aside = "$installed.old-$([Guid]::NewGuid().ToString('N'))"
        Move-Item -LiteralPath $installed -Destination $aside
        try {
            Move-Item -LiteralPath $Staged -Destination $installed
        } catch {
            Move-Item -LiteralPath $aside -Destination $installed
            throw
        }
        Remove-Item -LiteralPath $aside -Force -ErrorAction SilentlyContinue
    }

    # A `PATH` entry in the form it is compared in: variables expanded and no final separator; compared without case.
    function Get-PathKey([string]$Entry) {
        return [Environment]::ExpandEnvironmentVariables($Entry).TrimEnd([char[]]@("\", "/"))
    }

    # A `PATH` value with `Directory` as its first entry: unchanged when its first entry already names it and no other
    # does; otherwise every entry that names it is removed and `Directory` put first. Other entries keep their text.
    # Entries are compared by their characters: `-ieq` compares as a language does and takes `ss` for a sharp s, or
    # skips a soft hyphen, and would remove the entry of another folder.
    function Get-PathWithFirst([string]$Value, [string]$Directory) {
        if (-not $Value) {
            return $Directory
        }
        $key = Get-PathKey $Directory
        $entries = @($Value -split ";")
        $matching = @(for ($index = 0; $index -lt $entries.Count; $index++) {
            $same = [string]::Equals((Get-PathKey $entries[$index]), $key, [StringComparison]::OrdinalIgnoreCase)
            if ($entries[$index] -and $same) { $index }
        })
        if ($matching.Count -eq 1 -and $matching[0] -eq 0) {
            return $Value
        }
        $rest = @(for ($index = 0; $index -lt $entries.Count; $index++) {
            if ($matching -notcontains $index) { $entries[$index] }
        })
        return (@($Directory) + $rest) -join ";"
    }

    # Refuses a home that cannot stand on `PATH`: a semicolon ends an entry, and a variable's name between percent signs
    # is replaced by its value.
    function Assert-PathHome([string]$IncanHome) {
        $expanded = [Environment]::ExpandEnvironmentVariables($IncanHome)
        if ($IncanHome.Contains(";") -or -not [string]::Equals($expanded, $IncanHome, [StringComparison]::Ordinal)) {
            Fail "choose a home without a semicolon or a %VARIABLE% in its name, which PATH cannot hold: $IncanHome"
        }
    }

    # Puts the home's `bin` folder first on the user's `PATH`, for new terminals and for this one, moving an entry that
    # already names it. The stored value is read and written as stored, unexpanded and with its own registry kind, so
    # entries such as `%USERPROFILE%\...` stay variables; running programs are then told that it changed.
    function Publish-Commands([string]$BinDir) {
        $environment = Get-Item -LiteralPath "HKCU:\Environment"
        $stored = [string]$environment.GetValue("Path", "", "DoNotExpandEnvironmentNames")
        $value = Get-PathWithFirst $stored $BinDir
        if (-not [string]::Equals($value, $stored, [StringComparison]::Ordinal)) {
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($environment.GetValueNames() -contains "Path") {
                $kind = $environment.GetValueKind("Path")
            }
            Set-ItemProperty -LiteralPath "HKCU:\Environment" -Name "Path" -Value $value -Type $kind
            # Setting a user variable through .NET announces the change to running programs; this one is removed again.
            [Environment]::SetEnvironmentVariable("INCAN_INSTALL_PATH_CHANGED", "1", "User")
            [Environment]::SetEnvironmentVariable("INCAN_INSTALL_PATH_CHANGED", $null, "User")
            Say "  put first on your PATH for new terminals: $BinDir"
        }
        $env:Path = Get-PathWithFirst $env:Path $BinDir
    }

    # The `incan` a new terminal finds on the machine's `PATH`, which comes before the user's, or nothing. The search
    # ends at `BinDir`, when the machine's `PATH` names it too. It looks for the kinds of file a terminal starts by
    # name, `.ps1` among them for PowerShell.
    function Get-EarlierIncan([string]$BinDir) {
        $machine = Get-Item -ErrorAction SilentlyContinue -LiteralPath `
            "HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
        if (-not $machine) {
            return
        }
        $key = Get-PathKey $BinDir
        $programs = if ($env:PATHEXT) { $env:PATHEXT } else { ".COM;.EXE;.BAT;.CMD" }
        $kinds = @("$programs;.ps1" -split ";" | Where-Object { $_ })
        foreach ($entry in [string]$machine.GetValue("Path", "") -split ";") {
            $folder = Get-PathKey $entry.Trim('"')
            if ([string]::Equals($folder, $key, [StringComparison]::OrdinalIgnoreCase)) {
                return
            }
            if ($folder -notmatch '^([A-Za-z]:|\\\\)') {
                continue
            }
            foreach ($kind in $kinds) {
                if ([IO.File]::Exists("$folder\incan$kind")) {
                    return "$folder\incan$($kind.ToLowerInvariant())"
                }
            }
        }
    }

    # Says when new terminals will start another `incan` than the installed one, and what the user can do.
    function Write-EarlierIncan([string]$BinDir) {
        $earlier = Get-EarlierIncan $BinDir
        if ($earlier) {
            Say "  another incan is on the machine's PATH and will start instead in new terminals: $earlier"
            Say "  to use this one, uninstall that one or have its folder removed from the machine's PATH"
        }
    }

    # Runs `incan.exe toolchain install` with this home, leaving the caller's `INCAN_HOME` as it was. Its standard
    # output goes where the installer's own lines go.
    function Invoke-NativeInstall([string]$Incan, [string]$ArchivePath) {
        $previous = $env:INCAN_HOME
        try {
            $env:INCAN_HOME = $Options.IncanHome
            & $Incan toolchain install $ArchivePath | ForEach-Object { Say "$_" }
            if ($LASTEXITCODE -ne 0) {
                throw [System.OperationCanceledException]::new("$LASTEXITCODE")
            }
        } finally {
            $env:INCAN_HOME = $previous
        }
    }

    function Install-Toolchain {
        if ($Release -notmatch "^v[0-9][A-Za-z0-9.+-]*$") {
            Fail "use the generated installer for a qualified release"
        }
        Assert-PathHome $Options.IncanHome
        $localTarget = if (-not $Options.DryRun -or -not $Options.Target) { Get-LocalTarget } else { "" }
        $selected = if ($Options.Target) { $Options.Target } else { $localTarget }
        if (-not $Options.DryRun -and $selected -ne $localTarget) {
            Fail "cannot install a bundle for $selected on $localTarget"
        }
        $pins = Get-ReleasePins $selected
        $manifestSha, $archiveName, $archiveSha, $incanName, $incanSha, $lspName, $lspSha = $pins[1..7]
        $reference = "$ReleaseBase/$Release/package-$selected.json"
        if ($Options.Manifest) {
            $reference = $Options.Manifest
        }
        $separator = $reference.LastIndexOfAny([char[]]@("/", "\"))
        $base = if ($separator -ge 0) { $reference.Substring(0, $separator) } else { "." }

        $stage = Join-Path ([IO.Path]::GetTempPath()) "incan-install-$([Guid]::NewGuid().ToString('N'))"
        New-Item -ItemType Directory -Path $stage | Out-Null
        try {
            $manifestPath = Join-Path $stage "manifest.json"
            Copy-Asset $reference $manifestPath
            Assert-Checksum $manifestPath $manifestSha $reference
            Say "Incan $Release ($selected)"
            Say "  archive: $archiveName"
            Say "  release signer: $Signer"
            Say "  incan home: $($Options.IncanHome)"
            if ($Options.DryRun) {
                return
            }

            $binDir = Join-Path $Options.IncanHome "bin"
            New-Item -ItemType Directory -Force -Path $binDir | Out-Null
            $incan = Join-Path $stage "incan.exe"
            Copy-Asset "$base/$incanName" $incan
            Assert-Checksum $incan $incanSha $incanName
            $archivePath = Join-Path $stage $archiveName
            Copy-Asset $(if ($Options.Archive) { $Options.Archive } else { "$base/$archiveName" }) $archivePath
            Assert-Checksum $archivePath $archiveSha $archiveName
            Copy-Asset "$base/$archiveName.sigstore.json" "$archivePath.sigstore.json"
            $lsp = Join-Path $stage "incan-lsp.exe"
            Copy-Asset "$base/$lspName" $lsp
            Assert-Checksum $lsp $lspSha $lspName

            Invoke-NativeInstall $incan $archivePath
            Publish-LanguageServer $lsp $binDir
            Publish-Commands $binDir
            Write-EarlierIncan $binDir
        } finally {
            Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    # One argument in the form `CommandLineToArgvW` reads back as that argument:
    #
    #   argument        command-line text
    #   abc             abc
    #   (empty)         ""
    #   a b             "a b"
    #   say "hi"        "say \"hi\""
    #   a\b             a\b
    #   a\"b            "a\\\"b"
    #   a b\            "a b\\"
    #   \\server\x      \\server\x
    function ConvertTo-CommandLineArgument([string]$Argument) {
        if ($Argument -and $Argument -notmatch '[\s"]') {
            return $Argument
        }
        $text = [System.Text.StringBuilder]::new()
        [void]$text.Append('"')
        $backslashes = 0
        foreach ($character in $Argument.ToCharArray()) {
            if ($character -eq [char]'\') {
                $backslashes += 1
                continue
            }
            if ($character -eq [char]'"') {
                [void]$text.Append([char]'\', 2 * $backslashes + 1)
            } else {
                [void]$text.Append([char]'\', $backslashes)
            }
            [void]$text.Append($character)
            $backslashes = 0
        }
        [void]$text.Append([char]'\', 2 * $backslashes)
        [void]$text.Append('"')
        return $text.ToString()
    }

    # Starts the installed program with the arguments after `-Run NAME`, installing first when it is missing, and
    # leaves its exit status in `$LASTEXITCODE`. PowerShell's own start of a native program drops a quote inside an
    # argument and an empty argument, so the program is started directly with the command line built above. It keeps
    # this console and its streams; `INCAN_HOME` is set for it alone.
    function Start-Installed {
        $executable = Join-Path (Join-Path $Options.IncanHome "bin") "$($Options.Run).exe"
        if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
            Install-Toolchain
            if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
                Fail "installation did not provide executable: $executable"
            }
        }
        $start = [System.Diagnostics.ProcessStartInfo]::new($executable)
        $start.UseShellExecute = $false
        $start.Arguments = @($Options.Arguments | ForEach-Object { ConvertTo-CommandLineArgument $_ }) -join " "
        $start.EnvironmentVariables["INCAN_HOME"] = $Options.IncanHome
        # .NET keeps its own current folder, the one PowerShell started in; the program runs in this session's.
        $here = Get-Location -PSProvider FileSystem -ErrorAction SilentlyContinue
        $start.WorkingDirectory = if ($here) { $here.ProviderPath } else { [Environment]::CurrentDirectory }
        $program = [System.Diagnostics.Process]::Start($start)
        $program.WaitForExit()
        $global:LASTEXITCODE = $program.ExitCode
    }

    # One run. Its status is left in `$LASTEXITCODE`, which the started program sets under `-Run`.
    try {
        Read-Options $ScriptArguments
        if ($Options.Help) {
            Say $Usage
            $global:LASTEXITCODE = 0
            return
        }
        # Resolve a relative home before anything uses it, against this session's location, which .NET's own current
        # directory need not follow.
        $Options.IncanHome = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Options.IncanHome)
        if ($Options.Run) {
            Start-Installed
        } else {
            Install-Toolchain
            $global:LASTEXITCODE = 0
        }
    } catch [System.OperationCanceledException] {
        # The native installer refused and said why; its status is the run's.
        $global:LASTEXITCODE = [int]$_.Exception.Message
    } catch {
        [Console]::Error.WriteLine("install-incan: $($_.Exception.Message)")
        $global:LASTEXITCODE = 1
    }
} $args

# Run as a file, the status is the process's. Piped into the shell, `exit` would close the caller's terminal, so there
# the status stays in `$LASTEXITCODE`.
if (Get-Variable -Name PSCommandPath -ValueOnly -ErrorAction SilentlyContinue) {
    exit $LASTEXITCODE
}
