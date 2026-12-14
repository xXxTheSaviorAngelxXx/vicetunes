# Run after cargo build --release -p vicetunes. Checks the page script against a fake player page
# (tests\web-fixtures\lists.html) through WebView2's debug port: play and pause when clicks get lost,
# "play this one" in the queue, and search. No account and no game are needed.
param([string]$Exe = '', [int]$Port = 9347, [string]$Script = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'target\release\vicetunes.exe' }
$dir = Join-Path $env:TEMP ("ViceTunesLists-" + [guid]::NewGuid())
New-Item -ItemType Directory $dir | Out-Null
$oldHome = $env:VICETUNES_HOME
$env:VICETUNES_HOME = $dir
$none = [Threading.CancellationToken]::None

function Invoke-Page([string]$code) {
    $t = (Invoke-RestMethod "http://127.0.0.1:$Port/json") | Where-Object { $_.type -eq 'page' -and $_.url -like 'https://vicetunes.test*' } | Select-Object -First 1
    $ws = New-Object Net.WebSockets.ClientWebSocket
    [void]$ws.ConnectAsync($t.webSocketDebuggerUrl, $none).Wait(5000)
    $msg = @{ id = 1; method = 'Runtime.evaluate'; params = @{ expression = "(async()=>{$code})()"; awaitPromise = $true; returnByValue = $true; userGesture = $true } } | ConvertTo-Json -Depth 5 -Compress
    [void]$ws.SendAsync([ArraySegment[byte]][Text.Encoding]::UTF8.GetBytes($msg), 'Text', $true, $none).Wait()
    $buf = New-Object byte[] 262144
    $ms = New-Object IO.MemoryStream
    do { $r = $ws.ReceiveAsync([ArraySegment[byte]]$buf, $none).Result; $ms.Write($buf, 0, $r.Count) } until ($r.EndOfMessage)
    $ws.Dispose()
    $o = [Text.Encoding]::UTF8.GetString($ms.ToArray()) | ConvertFrom-Json
    if ($o.result.exceptionDetails) { throw ($o.result.exceptionDetails | ConvertTo-Json -Depth 6) }
    $o.result.result.value
}
$script:bad = 0
function Check([string]$name, [string]$code, [string]$want) {
    $got = Invoke-Page ("const sl=(ms)=>new Promise(r=>setTimeout(r,ms)); const A=window.__vtv1; const F=window.fake; const tg=(w)=>A.cmd(JSON.stringify({op:'toggle',id:1,want:w}));" + $code)
    if ("$got" -eq $want) { "  PASS  $name" } else { $script:bad++; "  FAIL  ${name}: got '$got', wanted '$want'" }
}

$app = $null
try {
    $a = "--instance lists$PID --duration 90 --web-mode unmapped --web-data-dir `"$dir\profile`" --web-fixture `"$root\tests\web-fixtures`" --web-url https://vicetunes.test/lists.html --web-arg --remote-debugging-port=$Port"
    if ($Script) { $a += " --web-script `"$Script`"" }
    $app = Start-Process $Exe -ArgumentList $a -WindowStyle Hidden -PassThru -RedirectStandardOutput "$dir\app.log" -RedirectStandardError "$dir\err.log"
    Start-Sleep -Seconds 6
    # play and pause
    Check 'play' 'tg(true); await sl(400); return F.playing+" "+F.clicks' 'true 1'
    Check 'play again while it plays does not pause' 'F.clicks=0; tg(true); await sl(1200); return F.playing+" "+F.clicks' 'true 0'
    Check 'pause' 'F.clicks=0; tg(false); await sl(400); return F.playing+" "+F.clicks' 'false 1'
    Check 'two lost clicks are repeated' 'F.clicks=0; F.lose=2; tg(true); await sl(4500); return F.playing+" "+F.clicks' 'true 3'
    Check 'the last wish wins' 'tg(false); await sl(50); tg(true); await sl(50); tg(false); await sl(2500); return F.playing' 'False'
    Check 'a list that loads does not hold play back' 'A.cmd(JSON.stringify({op:"search",id:2,q:"slow"})); await sl(50); tg(true); await sl(300); const r=F.playing; await sl(2500); return r' 'True'
    # queue
    Check 'the queue list leaves out the song that plays' 'F.song="Song 0"; const q=await A.run({op:"queue"}); return q.user.concat(q.up).map(e=>e.t).join(",")+" "+q.user.length+" "+q.ctx' 'Song 1,Song 2,Same,Song 4,Same,Song 6 2 My List'
    for ($i = 0; $i -lt 6; $i++) {
        $song = @('Song 1', 'Song 2', 'Same', 'Song 4', 'Same', 'Song 6')[$i]
        Check "queue entry $i plays" "F.song='Song 0'; await A.run({op:'playQueue',index:$i,title:'$song',artist:'Band'}); return F.song" $song
    }
    Check 'the queue moved on: still the chosen song' 'F.song="Song 1"; F.queue=["Song 2","Same","Song 4","Same","Song 6"]; await A.run({op:"playQueue",index:3,title:"Song 4",artist:"Band"}); return F.song' 'Song 4'
    Check 'a song that is gone is not replaced by another' 'F.song="X"; const r=await A.run({op:"playQueue",index:1,title:"Gone",artist:"Band"}); return F.song+" "+r.ok+" "+r.why' 'X false row-missing'
    Check 'a lost click on a row is repeated' 'F.playing=false; document.getElementById("pp").setAttribute("aria-label","Play"); F.loseRows=1; await A.run({op:"playQueue",index:0,title:"Song 2",artist:"Band"}); return F.song+" "+F.playing' 'Song 2 true'
    # search
    Check 'search gives its own results, complete' 'const r=await A.run({op:"search",q:"abba"}); const k={}; r.items.forEach(i=>{const x=i.u.split(":")[1];k[x]=(k[x]||0)+1}); return r.items.every(i=>i.t.startsWith("abba"))+" "+JSON.stringify(k)' 'true {"playlist":11,"track":14,"artist":6,"album":7}'
    Check 'the next search never shows the one before' 'const r=await A.run({op:"search",q:"queen"}); return r.items.length+" "+r.items.every(i=>i.t.startsWith("queen"))' '38 true'
    Check 'the best match, then songs' 'const r=await A.run({op:"search",q:"queen"}); return r.items.slice(0,4).map(i=>i.u.split(":")[1]).join(",")' 'playlist,track,track,track'
    Check 'a song from the results plays' 'const r=await A.run({op:"search",q:"muse"}); const t=r.items[2]; await A.run({op:"playSearch",q:"muse",track:t.u}); return (F.song===t.t)+" "+F.playing' 'true true'
    Check 'a song plays after another search was shown' 'const r=await A.run({op:"search",q:"blur"}); const t=r.items[1]; await A.run({op:"search",q:"other"}); await A.run({op:"playSearch",q:"blur",track:t.u}); return F.song===t.t' 'True'
    # another device plays (the fake page shows the strip "Playing on <name>" and a Connect panel)
    $remote = 'F.reset(); F.current="Laptop"; F.playing=true; F.show(); '
    Check 'remote playing at start: the page reports it with the name' ($remote + 'const n=A.np(); return n.remote+" "+n.dev+" "+n.playing') 'true Laptop true'
    Check 'local paused is not remote' 'F.reset(); F.playing=false; F.show(); const n=A.np(); return n.remote+" ["+n.dev+"] "+n.playing' 'false [] false'
    Check 'local playing is not remote' 'F.reset(); F.playing=true; F.show(); const n=A.np(); return n.remote+" ["+n.dev+"] "+n.playing' 'false [] true'
    Check 'a strip in another language is still remote, without a name' 'F.reset(); F.current="Laptop"; F.stripText="Reproduciendo en Laptop"; F.show(); const n=A.np(); return n.remote+" ["+n.dev+"]"' 'true []'
    Check 'a strip that names this browser is not remote' 'F.reset(); F.stripText="Playing on This web browser"; F.show(); const n=A.np(); return n.remote+" ["+n.dev+"]"' 'false []'
    Check 'next, previous, seek, shuffle, repeat while remote touch nothing' ($remote + 'const o=[]; for (const op of ["next","prev","seek","shuffle","repeat"]) { const r=await A.run({op, ms:5000, on:true, mode:"all"}); o.push(op+":"+r.ok+"/"+r.why); } return o.join(" ")+" hits="+F.remoteHits+" seeks="+F.seeks') 'next:false/remote prev:false/remote seek:false/remote shuffle:false/remote repeat:false/remote hits=0 seeks=0'
    Check 'the same presses work when this page plays' 'F.reset(); F.playing=true; F.show(); const r=await A.run({op:"next"}); return r.ok+" "+F.nextClicks' 'true 1'
    Check 'a pause is not given to another device' ($remote + 'const r=await A.toggle(false); return r.ok+"/"+r.why+" "+F.playing+" "+F.remoteHits+" "+F.current') 'false/remote true 0 Laptop'
    Check 'the pause menu and the radio station leave another device alone' ($remote + 'const m=A.menu(true), r=A.radio("pause"), p=A.radio("play"); return m.why+" "+r.why+" "+p.why+" "+F.remoteHits+" "+F.playing') 'remote remote remote 0 true'
    Check 'Play here moves the playback and the page confirms it' ($remote + 'const r=await A.run({op:"transfer",here:true}); return r.ok+" "+F.current+" "+F.remoteHits+" "+A.np().remote+" panel="+!!document.querySelector("aside[aria-label=\"Connect to a device\"]")') 'true This web browser 0 false panel=false'
    Check 'Play here that Spotify does not do says so and leaves the panel closed' ($remote + 'F.transferFail=true; const r=await A.run({op:"transfer",here:true}); return r.ok+"/"+r.why+" "+F.current+" "+F.remoteHits+" panel="+!!document.querySelector("aside[aria-label=\"Connect to a device\"]")') 'false/no-change Laptop 0 panel=false'
    Check 'Play while remote moves here first, then plays' ('F.reset(); F.current="Laptop"; F.playing=false; F.show(); const r=await A.toggle(true); return r.ok+" "+F.current+" "+F.playing+" "+F.remoteHits') 'true This web browser true 0'
    Check 'Play while remote and playing keeps it playing here' ($remote + 'const r=await A.toggle(true); return r.ok+" "+F.current+" "+F.playing+" "+F.remoteHits') 'true This web browser true 0'
    Check 'choosing a song of the queue while remote plays it here' ($remote + 'const r=await A.run({op:"playQueue",index:0,title:"Song 1",artist:"Band"}); return r.ok+" "+F.song+" "+F.current+" "+F.remoteHits') 'true Song 1 This web browser 0'
    Check 'choosing a search result while remote plays it here' 'F.reset(); const r=await A.run({op:"search",q:"muse"}); const t=r.items[2]; F.current="Laptop"; F.playing=true; F.show(); const p=await A.run({op:"playSearch",q:"muse",track:t.u}); return (F.song===t.t)+" "+F.current+" "+F.remoteHits' 'true This web browser 0'
    Check 'the device list: current first, then the others, panel closed again' 'F.reset(); F.current="Laptop"; F.show(); const r=await A.run({op:"devices"}); return r.t+" "+r.items.map(i=>i.n+(i.cur?"*":"")+(i.me?"@":"")+(i.k?"#":"")).join(",")+" panel="+!!document.querySelector("aside[aria-label=\"Connect to a device\"]")' 'devices Laptop*,This web browser@#,Speaker# panel=false'
    Check 'the device list when this page is the current device' 'F.reset(); const r=await A.run({op:"devices"}); return r.items.map(i=>i.n+(i.cur?"*":"")+(i.me?"@":"")).join(",")' 'This web browser*@,Laptop,Speaker'
    Check 'a device that disappears is gone from the next read' 'F.reset(); F.current="Laptop"; F.all=["This web browser","Laptop"]; const r=await A.run({op:"devices"}); return r.items.map(i=>i.n).join(",")' 'Laptop,This web browser'
    Check 'an open panel stays open, a closed one stays closed' 'F.reset(); document.getElementById("cb").click(); await sl(900); await A.run({op:"devices"}); const open=!!document.querySelector("aside[aria-label=\"Connect to a device\"]"); document.getElementById("cb").click(); await sl(100); return open+" "+!document.querySelector("aside[aria-label=\"Connect to a device\"]")' 'true true'
    Check 'choosing another device moves the playback to it' 'F.reset(); const r=await A.run({op:"transfer",key:"devspeaker",name:"Speaker",index:2}); const n=A.np(); return r.ok+" "+F.current+" "+n.remote+" "+n.dev' 'true Speaker true Speaker'
    Check 'a device is also found by its name' 'F.reset(); const r=await A.run({op:"transfer",name:"Laptop",index:1}); return r.ok+" "+F.current' 'true Laptop'
    Check 'a device that is gone cannot be chosen' 'F.reset(); const r=await A.run({op:"transfer",key:"devgone",name:"Gone",index:1}); return r.ok+"/"+r.why+" "+F.current+" "+F.picks' 'false/row-missing This web browser 0'
    Check 'no Connect button: the health says so' 'F.reset(); F.noPicker(true); const a=A.health().features.connectBtn; F.noPicker(false); return a+" "+A.health().features.connectBtn' 'false true'
    Check 'a picker that cannot be read: no list, no press on the other device' ($remote + 'F.noPicker(true); const d=await A.run({op:"devices"}); const t=await A.toggle(true); const s=await A.run({op:"playQueue",index:0,title:"Song 1",artist:"Band"}); return d.t+"/"+d.why+" "+t.ok+"/"+t.why+" "+s.ok+"/"+s.why+" "+F.remoteHits+" "+F.current') 'err/connect-missing false/connect-missing false/connect-missing 0 Laptop'
} finally {
    $env:VICETUNES_HOME = $oldHome
    if ($app -and -not $app.HasExited) { Stop-Process -InputObject $app -Force }
}
if ($script:bad) { "$($script:bad) check(s) failed"; exit 1 }
'Lists test passed'
