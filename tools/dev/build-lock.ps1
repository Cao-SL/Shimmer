<#
.SYNOPSIS
  编译锁：这台机器上同一时间只跑一个编译（开发机 8 GB 内存，两个编译同时跑会把内存用光）。
.DESCRIPTION
  用法（点引用后调用）：
    . "$PSScriptRoot\build-lock.ps1"
    $lock = Enter-ShimmerBuildLock -What 'verify full'
    try { ... } finally { Exit-ShimmerBuildLock $lock }
  Windows 用全局命名互斥量 Global\ShimmerBuildLock，所有分支、工作树和终端共用；
  持有者的进程退出时系统自动释放（下一个等待者拿到"被放弃的"互斥量，照常继续）。
  其他平台用临时目录里的文件锁，进程退出时同样自动释放。
  只想给单条命令加锁时用 with-build-lock.ps1。
#>

function Enter-ShimmerBuildLock {
    param([string]$What = 'build', [int]$TimeoutMinutes = 180)
    $deadline = (Get-Date).AddMinutes($TimeoutMinutes)
    $isWindows = [Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT
    $announced = $false
    while ($true) {
        if ($isWindows) {
            $mutex = New-Object System.Threading.Mutex($false, 'Global\ShimmerBuildLock')
            try {
                $got = $mutex.WaitOne(0)
            } catch [System.Threading.AbandonedMutexException] {
                # 上一个持有者没释放就退出了，锁已归我们
                $got = $true
            }
            if ($got) {
                if ($announced) { Write-Host "[编译锁] 已拿到，开始：$What" }
                return [pscustomobject]@{ Kind = 'mutex'; Handle = $mutex }
            }
            $mutex.Dispose()
        } else {
            $path = Join-Path ([IO.Path]::GetTempPath()) 'shimmer-build.lock'
            try {
                $stream = [IO.File]::Open($path, 'OpenOrCreate', 'ReadWrite', 'None')
                if ($announced) { Write-Host "[编译锁] 已拿到，开始：$What" }
                return [pscustomobject]@{ Kind = 'file'; Handle = $stream }
            } catch [System.IO.IOException] {
            }
        }
        if ((Get-Date) -gt $deadline) { throw "[编译锁] 等了 $TimeoutMinutes 分钟仍没拿到，放弃：$What" }
        if (-not $announced) {
            $others = @(Get-Process cargo, rustc, node -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)($($_.Id))" })
            Write-Host "[编译锁] 另一个编译正在进行，排队等待：$What。正在运行：$($others -join ', ')"
            $announced = $true
        }
        Start-Sleep -Seconds 2
    }
}

function Exit-ShimmerBuildLock {
    param($Lock)
    if (-not $Lock) { return }
    if ($Lock.Kind -eq 'mutex') {
        try { $Lock.Handle.ReleaseMutex() } catch { }
        $Lock.Handle.Dispose()
    } else {
        $Lock.Handle.Dispose()
    }
}
