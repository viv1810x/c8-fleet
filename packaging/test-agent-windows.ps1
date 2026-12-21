# Installs Fleet Agent for Windows from a freshly built zip, the way a user does, and checks that it
# really works on this machine: pairing, stats, processes, files, a screen picture, mouse and keyboard,
# how fast pictures are made, and that they are paced to what the app confirms.
# Then removes it again and checks that nothing is left. The GitHub build runs this on a Windows machine.
#
#   packaging\test-agent-windows.ps1 -Zip out\fleet-agent-windows-x64.zip -Probe fleet-agent\target\release\examples\probe.exe
param(
    [Parameter(Mandatory)][string]$Zip,
    [Parameter(Mandatory)][string]$Probe,
    [string]$Out = 'test-out'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$Probe = (Resolve-Path $Probe).Path
$script:failed = @()
function Check([string]$what, $ok) {
    if ($ok) { Write-Host "  ok    $what" } else { Write-Host "  FAIL  $what"; $script:failed += $what }
}
function Note([string]$what) { Write-Host "  note  $what" }
# the answer to one request, from the probe's output: @{ ok = $true; value = <parsed json> } or @{ ok = $false; error = '...' }
function Answer($lines, [string]$method, [int]$nth = 0) {
    $hit = @($lines | Where-Object { $_ -like "${method}: *" })
    if ($hit.Count -le $nth) { return @{ ok = $false; error = 'no answer' } }
    $text = $hit[$nth].Substring($method.Length + 2)
    if ($text.StartsWith('ok ')) {
        $v = $null
        try { $v = $text.Substring(3) | ConvertFrom-Json } catch { }
        return @{ ok = $true; value = $v; text = $text }
    }
    return @{ ok = $false; error = ($text -replace '^ERR ', '') }
}
# what to show of a long answer
function Short([string]$s) { if ($s.Length -gt 300) { $s.Substring(0, 300) + '...' } else { $s } }

# a screen size like a real PC's, where the machine lets us (the build machines start at 1024x768)
try { & powershell.exe -NoProfile -Command 'Set-DisplayResolution -Width 1920 -Height 1080 -Force' 2>&1 | Out-Null; Start-Sleep -Seconds 2 } catch { }
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
Write-Host "This machine: $((Get-CimInstance Win32_OperatingSystem).Caption), screen $($screen.Width)x$($screen.Height), session $([System.Diagnostics.Process]::GetCurrentProcess().SessionId)"

# ---------------------------------------------------------------- install
Write-Host "`nInstalling"
$rel = Join-Path $Out 'rel'
New-Item -ItemType Directory -Force $rel | Out-Null
Copy-Item $Zip $rel
$name = Split-Path -Leaf $Zip
"$((Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLower())  $name" | Set-Content "$rel\$name.sha256"
$env:FLEET_BASE = $rel
& "$root\install.ps1"
$dir = "$env:LOCALAPPDATA\Programs\Fleet Agent"
Start-Sleep -Seconds 2

Check 'the agent runs in the background, without a window' ([bool](Get-Process fleet-agentw -ErrorAction SilentlyContinue))
$run = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).'Fleet Agent'
Check "it starts at sign-in: $run" ($run -like '*\Fleet Agent\fleet-agentw.exe" run')
$rule = Get-NetFirewallRule -DisplayName 'Fleet Agent' -ErrorAction SilentlyContinue
Check 'the firewall rule exists' ([bool]$rule)
if ($rule) {
    $app = ($rule | Get-NetFirewallApplicationFilter).Program
    $port = ($rule | Get-NetFirewallPortFilter).LocalPort
    Check "the firewall rule is for the agent only: $app, port $port" (($app -like '*\Fleet Agent\fleet-agentw.exe') -and ($port -eq '47801'))
}
Check 'it listens on port 47801' ([bool](Get-NetTCPConnection -LocalPort 47801 -State Listen -ErrorAction SilentlyContinue))
Check 'the folder is on the PATH for new terminals' ([Environment]::GetEnvironmentVariable('Path', 'User') -like "*$dir*")

$link = (& "$dir\fleet-qr.exe" --link) -join ''
Check "fleet-qr gives a pairing link: $($link -replace 'ak=[^&]+', 'ak=(key)')" (($link -like 'fleet://add?*') -and ($link -match '[?&]k=Windows') -and ($link -match '&ak=') -and ($link -match '&g=pc'))
$qr = & "$dir\fleet-qr.exe" --no-agent
Check "fleet-qr draws the code ($(@($qr).Count) lines)" ((@($qr).Count -gt 15) -and (($qr -join '') -match [char]0x2580))
Check 'fleet-agent --version' ((& "$dir\fleet-agent.exe" --version) -like 'fleet-agent *')

# ---------------------------------------------------------------- a window to click and type into
$typed = Join-Path $Out 'typed.txt'
Remove-Item $typed, "$typed.stop" -ErrorAction SilentlyContinue
$env:FLEET_TYPED = $typed
$form = Join-Path $Out 'form.ps1'
@'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$f = New-Object System.Windows.Forms.Form
$f.Text = 'Fleet test window'; $f.StartPosition = 'Manual'; $f.TopMost = $true
$f.Location = New-Object System.Drawing.Point(100, 100); $f.Size = New-Object System.Drawing.Size(500, 300)
$b = New-Object System.Windows.Forms.Button; $b.Text = 'Focus is here at first'; $b.Dock = 'Top'; $f.Controls.Add($b)
$t = New-Object System.Windows.Forms.TextBox; $t.Multiline = $true; $t.Dock = 'Fill'; $t.Font = New-Object System.Drawing.Font('Consolas', 16); $f.Controls.Add($t)
$t.BringToFront(); $f.ActiveControl = $b
# Ctrl+A must arrive as a real key combination, not as the letter "a"
$t.Add_KeyDown({ if ($_.Control -and $_.KeyCode -eq 'A') { $t.SelectAll(); $_.SuppressKeyPress = $true } })
$timer = New-Object System.Windows.Forms.Timer; $timer.Interval = 300
$timer.Add_Tick({ [IO.File]::WriteAllText($env:FLEET_TYPED, $t.Text); if (Test-Path "$env:FLEET_TYPED.stop") { $f.Close() } })
$timer.Start()
[System.Windows.Forms.Application]::Run($f)
'@ | Set-Content $form
$win = Start-Process powershell.exe -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$form`"" -PassThru
# the window writes its text to a file as soon as it is up and running: wait for that, not for a fixed time
$up = $false
for ($i = 0; $i -lt 120 -and -not $up; $i++) { Start-Sleep -Milliseconds 500; $up = Test-Path $typed }
Check 'the test window opened' $up
Start-Sleep -Seconds 1

# ---------------------------------------------------------------- ask the agent things
Write-Host "`nTalking to the agent"
$env:FLEET_SAVE_FRAME = Join-Path $Out 'screen.jpg'
$env:FLEET_FULL = '1'   # whole answers, so they can be read as JSON
# the middle of the text box, as a fraction of the screen (what the app sends)
$cx = [math]::Round(350 / ($screen.Width - 1), 5); $cy = [math]::Round(280 / ($screen.Height - 1), 5)
$req = Join-Path $Out 'requests.txt'
@"
hello
stats
procs
power.can
awake.set {"on":true}
awake.get
awake.set {"on":false}
audio.get
media.get
brightness.get
fs.mkdir {"path":"~/fleet-test/sub"}
fs.write {"path":"~/fleet-test/a.txt","data":"aGVsbG8gZmxlZXQ="}
fs.read {"path":"~/fleet-test/a.txt"}
fs.rename {"path":"~/fleet-test/a.txt","to":"~/fleet-test/b.txt"}
fs.list {"path":"~/fleet-test"}
fs.list {"path":"/"}
fs.list {"path":"/C:"}
fs.mkdir {"path":"/nowhere"}
fs.rm {"path":"~/fleet-test","recursive":true}
tcp.open {"port":9}
screen.start {"maxw":1280,"fps":10,"quality":70}
screen.view {"mon":0}
in.move {"x":$cx,"y":$cy}
in.btn {"b":272,"down":true}
in.btn {"b":272,"down":false}
sleep {"ms":500}
in.text {"text":"Fleet types 123 é"}
sleep {"ms":1500}
"@ | Set-Content $req
$a = @(& $Probe 127.0.0.1 "@$req" 2>&1 | ForEach-Object { "$_" })
$a | Where-Object { $_ -notlike 'frame *' } | ForEach-Object { Write-Host "    $(Short $_)" }
$frames = @($a | Where-Object { $_ -like 'frame *' })
Write-Host "    ($($frames.Count) pictures received; first: $($frames | Select-Object -First 1))"

$r = Answer $a 'hello';  Check "hello: $($r.text)" ($r.ok -and $r.value.version)
$r = Answer $a 'stats';  $s = $r.value
Check "stats: $($s.os), $($s.cores) cores / $($s.threads) threads, memory $([math]::Round($s.memTotal / 1GB, 1)) GB, up $([math]::Round($s.uptime)) s" ($r.ok -and ($s.os -like 'Windows*') -and ($s.memTotal -gt 0) -and ($s.memFree -gt 0) -and ($s.cores -ge 1) -and ($s.uptime -gt 0) -and ($s.host -eq $env:COMPUTERNAME))
Check "stats: disks $(($s.disks | ForEach-Object { "$($_.path) $([math]::Round($_.free / 1GB))/$([math]::Round($_.total / 1GB)) GB" }) -join ', ')" (@($s.disks).Count -ge 1 -and $s.disks[0].path -eq $env:SystemDrive)
$r = Answer $a 'procs';  $mine = @($r.value | Where-Object { $_.mine })
Check "processes: $(@($r.value).Count) listed, $($mine.Count) mine (e.g. $(($mine | Select-Object -First 3 | ForEach-Object { $_.name }) -join ', ')), others owned by: $((@($r.value | Where-Object { -not $_.mine } | ForEach-Object { $_.user } | Sort-Object -Unique)) -join ', ')" ($r.ok -and @($r.value).Count -ge 5 -and $mine.Count -ge 1 -and ($mine[0].user -eq $env:USERNAME))
Check 'keep awake turns on' ((Answer $a 'awake.get').value.on -eq $true)
Check 'keep awake turns off' ((Answer $a 'awake.set' 1).value.on -eq $false)
$r = Answer $a 'audio.get'; if ($r.ok) { Note "sound: $($r.text)" } else { Note "sound: '$($r.error)' (a build machine has no speakers)" }
Check 'sound answers either with a volume or a clear message' ($r.ok -or ($r.error -like 'No sound*'))
$r = Answer $a 'media.get'; Check "media: $($r.text)" $r.ok
$r = Answer $a 'brightness.get'; Check "brightness: $(if ($r.ok) { $r.text } else { $r.error })" ($r.ok -or ($r.error -like '*no adjustable*'))
Check 'files: write then read gives the same bytes' ((Answer $a 'fs.read').value.data -eq 'aGVsbG8gZmxlZXQ=')
$r = Answer $a 'fs.list'; $names = @($r.value.items | ForEach-Object { $_.n })
Check "files: listing $($r.value.path) shows $($names -join ', ') (parent $($r.value.parent))" ($r.ok -and ($names -contains 'b.txt') -and ($names -contains 'sub') -and ($names -notcontains 'a.txt') -and ($r.value.path -like '?:/Users/*/fleet-test') -and ($r.value.parent -like '?:/Users/*'))
$r = Answer $a 'fs.list' 1
Check "files: above the drives: $(($r.value.items | ForEach-Object { $_.n }) -join ', ')" ($r.ok -and ($r.value.path -eq '/') -and (@($r.value.items | ForEach-Object { $_.n }) -contains $env:SystemDrive))
$r = Answer $a 'fs.list' 2
Check "files: opening a drive from that list: $($r.value.path), parent $($r.value.parent)" ($r.ok -and ($r.value.path -eq "$env:SystemDrive/") -and ($r.value.parent -eq '/') -and (@($r.value.items | ForEach-Object { $_.n }) -contains 'Windows'))
$r = Answer $a 'fs.mkdir' 1; Check "files: refuses a path that names no drive: $($r.error)" (-not $r.ok)
Check 'files: delete' ((Answer $a 'fs.rm').ok -and -not (Test-Path "$env:USERPROFILE\fleet-test"))
$r = Answer $a 'tcp.open'; Check "terminal with nothing listening explains itself: '$($r.error)'" ((-not $r.ok) -and ($r.error -like '*OpenSSH*'))
$r = Answer $a 'screen.start'
Check "screen: $($r.text)" ($r.ok -and ($r.value.w -eq $screen.Width) -and ($r.value.h -eq $screen.Height))
Check 'screen: pictures arrive' ($frames.Count -ge 1)
$jpg = $env:FLEET_SAVE_FRAME
if (Test-Path $jpg) {
    $bmp = [System.Drawing.Bitmap]::new($jpg)
    $colours = @{}
    for ($y = 5; $y -lt $bmp.Height; $y += [math]::Max(1, [int]($bmp.Height / 40))) {
        for ($x = 5; $x -lt $bmp.Width; $x += [math]::Max(1, [int]($bmp.Width / 40))) { $c = $bmp.GetPixel($x, $y); $colours["$([int]($c.R / 16)),$([int]($c.G / 16)),$([int]($c.B / 16))"] = 1 }
    }
    Check "screen: the picture is $($bmp.Width)x$($bmp.Height), $((Get-Item $jpg).Length) bytes, $($colours.Count) different colours (not blank)" ($bmp.Width -gt 300 -and $colours.Count -ge 3)
    $bmp.Dispose()
} else { Check 'screen: a picture was saved' $false }
$text = if (Test-Path $typed) { [IO.File]::ReadAllText($typed) } else { '(no file)' }
if ($text -ne 'Fleet types 123 é') {
    # a busy machine can swallow the first click (another window taking the foreground): once more, from a clean box
    Note "first try gave '$text'; clicking and typing once more"
    $req2 = Join-Path $Out 'requests2.txt'
    @"
screen.start {"maxw":1280,"fps":10,"quality":70}
in.move {"x":$cx,"y":$cy}
in.btn {"b":272,"down":true}
in.btn {"b":272,"down":false}
sleep {"ms":700}
in.key {"sym":65507,"down":true}
in.key {"sym":97,"down":true}
in.key {"sym":97,"down":false}
in.key {"sym":65507,"down":false}
in.text {"text":"Fleet types 123 é"}
sleep {"ms":1500}
"@ | Set-Content $req2
    & $Probe 127.0.0.1 "@$req2" 2>&1 | Out-Null
    $text = if (Test-Path $typed) { [IO.File]::ReadAllText($typed) } else { '(no file)' }
}
Check "mouse click + typing reached the test window: '$text'" ($text -eq 'Fleet types 123 é')

# shortcuts (Ctrl+A), special keys (Enter, Backspace) and the pointer position
@"
screen.start {"maxw":1280,"fps":10,"quality":70}
in.key {"sym":65507,"down":true}
in.key {"sym":97,"down":true}
in.key {"sym":97,"down":false}
in.key {"sym":65507,"down":false}
in.text {"text":"okk"}
in.key {"sym":65288,"down":true}
in.key {"sym":65288,"down":false}
in.key {"sym":65293,"down":true}
in.key {"sym":65293,"down":false}
in.text {"text":"2"}
sleep {"ms":1200}
in.move {"x":0.25,"y":0.75}
sleep {"ms":300}
screen.stop
"@ | Set-Content $req
$a = @(& $Probe 127.0.0.1 "@$req" 2>&1 | ForEach-Object { "$_" })
$text = if (Test-Path $typed) { [IO.File]::ReadAllText($typed) } else { '(no file)' }
Check "Ctrl+A replaced the text, Backspace and Enter work: '$($text -replace "`r`n", '\n')'" ($text -eq "ok`r`n2")
$pos = [System.Windows.Forms.Cursor]::Position
$wantX = [math]::Round(0.25 * ($screen.Width - 1)); $wantY = [math]::Round(0.75 * ($screen.Height - 1))
Check "the pointer went where it was sent: at $($pos.X),$($pos.Y), wanted $wantX,$wantY" (([math]::Abs($pos.X - $wantX) -le 2) -and ([math]::Abs($pos.Y - $wantY) -le 2))

# the app sends mouse and keys without waiting for an answer: they must still be applied in the order sent
@"
screen.start {"maxw":1280,"fps":10,"quality":70}
in.key {"sym":65507,"down":true}
in.key {"sym":97,"down":true}
in.key {"sym":97,"down":false}
in.key {"sym":65507,"down":false}
!in.text {"text":"first"}
!in.key {"sym":65293,"down":true}
!in.key {"sym":65293,"down":false}
!in.text {"text":"second"}
!in.key {"sym":65293,"down":true}
!in.key {"sym":65293,"down":false}
!in.text {"text":"third"}
sleep {"ms":1500}
"@ | Set-Content $req
& $Probe 127.0.0.1 "@$req" 2>&1 | Out-Null
$text = if (Test-Path $typed) { [IO.File]::ReadAllText($typed) } else { '(no file)' }
Check "keys sent without waiting arrive in order: '$($text -replace "`r`n", '\n')'" ($text -eq "first`r`nsecond`r`nthird")

# Fleet's own phone keyboard sends Shift as a held key and the letter as its small form; and an app that
# goes away while holding a key (here: Shift, never released) must not leave it down
Add-Type -Namespace Fleet -Name Keys -MemberDefinition '[DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);'
@"
screen.start {"maxw":1280,"fps":10,"quality":70}
in.key {"sym":65507,"down":true}
in.key {"sym":97,"down":true}
in.key {"sym":97,"down":false}
in.key {"sym":65507,"down":false}
!in.key {"sym":65505,"down":true}
!in.key {"sym":97,"down":true}
!in.key {"sym":97,"down":false}
!in.key {"sym":65505,"down":false}
!in.key {"sym":98,"down":true}
!in.key {"sym":98,"down":false}
!in.key {"sym":65505,"down":true}
!in.key {"sym":49,"down":true}
!in.key {"sym":49,"down":false}
sleep {"ms":1200}
"@ | Set-Content $req
& $Probe 127.0.0.1 "@$req" 2>&1 | Out-Null
Start-Sleep -Milliseconds 500
$text = if (Test-Path $typed) { [IO.File]::ReadAllText($typed) } else { '(no file)' }
Check "Shift from the phone keyboard gives capitals and upper signs: '$text'" ($text -eq 'Ab!')
$shift = [Fleet.Keys]::GetAsyncKeyState(0x10) -band 0x8000
Check 'a key the app left held is let go when it disconnects' ($shift -eq 0)

# ---------------------------------------------------------------- speed
Write-Host "`nSpeed"
# the pointer moves all the time, so every picture differs from the one before
$moves = (0..69 | ForEach-Object { "in.move {`"x`":$([math]::Round(0.3 + $_ * 0.008, 4)),`"y`":0.6}`nsleep {`"ms`":40}" }) -join "`n"
"screen.start {`"maxw`":1280,`"fps`":30,`"quality`":55,`"ack`":true}`nscreen.view {`"mon`":0,`"maxw`":1280,`"fps`":30,`"quality`":55}`n$moves`nscreen.stop" | Set-Content $req
# 1. an app that asked to confirm pictures and then does not: the agent must hold back, not pile pictures up
$a = @(& $Probe 127.0.0.1 "@$req" 2>&1 | ForEach-Object { "$_" })
$held = @($a | Where-Object { $_ -like 'frame *' }).Count
$r = Answer $a 'screen.start'
Check "the agent says it paces pictures: acks=$($r.value.acks)" ($r.ok -and $r.value.acks -eq $true)
Check "unconfirmed pictures are held back: $held sent in 3 s of pointer movement" ($held -ge 1 -and $held -le 3)
# 2. the same with every picture confirmed, as the app does
$env:FLEET_ACK = '1'
$a = @(& $Probe 127.0.0.1 "@$req" 2>&1 | ForEach-Object { "$_" })
Remove-Item Env:FLEET_ACK
$at = @($a | Where-Object { $_ -like 'frame *' } | ForEach-Object { [int](($_ -split ' at ')[1] -replace ' ms', '') })
$rate = if ($at.Count -gt 1) { [math]::Round(($at.Count - 1) * 1000 / [math]::Max(1, $at[-1] - $at[0]), 1) } else { 0 }
$kb = @($a | Where-Object { $_ -like 'frame *' } | ForEach-Object { [int](($_ -split ' ')[4]) } | Measure-Object -Average).Average / 1024
Check "confirmed pictures flow: $($at.Count) in $([math]::Round(($at[-1] - $at[0]) / 1000.0, 1)) s = $rate a second (asked for 30), about $([math]::Round($kb)) KB each" ($at.Count -ge 20)

# what each step of making a picture costs on this machine
$env:FLEET_BENCH_SAVE = Join-Path $Out 'bench.jpg'
$bench = @(& "$dir\fleet-agent.exe" bench 2>&1 | ForEach-Object { "$_" })
Remove-Item Env:FLEET_BENCH_SAVE
$bench | ForEach-Object { Write-Host "    $_" }
$bench | Set-Content (Join-Path $Out 'bench.txt')
Check 'the speed test ran' ([bool]($bench | Where-Object { $_ -like 'To *' }))
if ($bench | Where-Object { $_ -like 'Fast reading*not available*' }) { Note 'this machine has no Desktop Duplication: the agent reads the screen the slower way here' }

# closing a program the polite way: the test window
"proc.kill {`"pid`":$($win.Id)}" | Set-Content $req
$r = @(& $Probe 127.0.0.1 "@$req" 2>&1 | ForEach-Object { "$_" })
$gone = $win.WaitForExit(5000)
Check "'Close it' closes a program's window ($r)" $gone
if (-not $gone) { New-Item "$typed.stop" -ItemType File -Force | Out-Null; Start-Sleep 1; Stop-Process -Id $win.Id -Force -ErrorAction SilentlyContinue }

$log = "$env:APPDATA\fleet-agent\agent.log"
if (Test-Path $log) { Copy-Item $log $Out; Write-Host "`nThe agent's log:"; Get-Content $log | ForEach-Object { Write-Host "    $_" } }
Check 'the background agent keeps a log' (Test-Path $log)
$fast = @(Get-Content $log -ErrorAction SilentlyContinue | Where-Object { $_ -like 'screen 0:*fast reading*' })
if ($bench | Where-Object { $_ -like 'Fast reading*pictures*' }) {
    Check "the background agent reads the screen the fast way: $($fast | Select-Object -Last 1)" ($fast.Count -ge 1)
}

# ---------------------------------------------------------------- remove
Write-Host "`nRemoving"
& "$root\install.ps1" -Uninstall
Start-Sleep -Seconds 1
Check 'the agent is stopped' (-not (Get-Process fleet-agentw, fleet-agent -ErrorAction SilentlyContinue))
Check 'it no longer starts at sign-in' (-not (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).'Fleet Agent')
Check 'the firewall rule is gone' (-not (Get-NetFirewallRule -DisplayName 'Fleet Agent' -ErrorAction SilentlyContinue))
Check 'its folder is gone' (-not (Test-Path $dir))
Check 'the PATH entry is gone' ([Environment]::GetEnvironmentVariable('Path', 'User') -notlike "*$dir*")

Remove-Item -Recurse -Force $rel -ErrorAction SilentlyContinue
if ($script:failed.Count) {
    Write-Host "`n$($script:failed.Count) check(s) failed:"; $script:failed | ForEach-Object { Write-Host "  - $_" }
    exit 1
}
Write-Host "`nAll checks passed."
