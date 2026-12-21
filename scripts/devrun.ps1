param([switch]$Release)

$buildArgs = @("build", "-p", "aurora", "-p", "helper")
$mode = if ($Release)
{ "release" 
} else
{ "debug" 
}
if ($Release)
{
    $buildArgs += "--release"
}

& cargo @buildArgs
if ($LASTEXITCODE -eq 0)
{
    & ".\target\$mode\aurora.exe" @args
}
