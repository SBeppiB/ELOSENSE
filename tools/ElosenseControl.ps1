Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$dictionary = Join-Path $root "dictionary"
$app = Join-Path $root "src-tauri\target\release\elosense-desktop.exe"
$cli = Join-Path $root "target\release\elosense.exe"
$db = Join-Path $env:APPDATA "com.elosense.desktop\elosense.db"
$python = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $python) { $python = "python" }

[System.Windows.Forms.Application]::EnableVisualStyles()

$background = [System.Drawing.Color]::FromArgb(18, 18, 22)
$panel = [System.Drawing.Color]::FromArgb(30, 30, 36)
$accent = [System.Drawing.Color]::FromArgb(86, 156, 214)
$text = [System.Drawing.Color]::FromArgb(235, 235, 240)
$muted = [System.Drawing.Color]::FromArgb(160, 160, 170)

$form = New-Object System.Windows.Forms.Form
$form.Text = "Elosense Control"
$form.ClientSize = New-Object System.Drawing.Size(620, 540)
$form.StartPosition = "CenterScreen"
$form.BackColor = $background
$form.ForeColor = $text
$form.Font = New-Object System.Drawing.Font("Segoe UI", 10)
$form.MinimumSize = New-Object System.Drawing.Size(620, 540)

$title = New-Object System.Windows.Forms.Label
$title.Text = "ELOSENSE"
$title.Font = New-Object System.Drawing.Font("Segoe UI Semibold", 22)
$title.ForeColor = $text
$title.AutoSize = $true
$title.Location = New-Object System.Drawing.Point(24, 18)
$form.Controls.Add($title)

$subtitle = New-Object System.Windows.Forms.Label
$subtitle.Text = "One-click dictionary control"
$subtitle.ForeColor = $muted
$subtitle.AutoSize = $true
$subtitle.Location = New-Object System.Drawing.Point(27, 58)
$form.Controls.Add($subtitle)

$status = New-Object System.Windows.Forms.Label
$status.Text = "Ready"
$status.ForeColor = $muted
$status.AutoSize = $false
$status.Size = New-Object System.Drawing.Size(570, 22)
$status.Location = New-Object System.Drawing.Point(27, 88)
$form.Controls.Add($status)

function New-Button($label, $x, $y, $width, $height, $primary) {
    $button = New-Object System.Windows.Forms.Button
    $button.Text = $label
    $button.Location = New-Object System.Drawing.Point($x, $y)
    $button.Size = New-Object System.Drawing.Size($width, $height)
    $button.FlatStyle = "Flat"
    $button.FlatAppearance.BorderSize = 1
    $button.FlatAppearance.BorderColor = if ($primary) { $accent } else { $panel }
    $button.BackColor = if ($primary) { $accent } else { $panel }
    $button.ForeColor = $text
    $button.Cursor = [System.Windows.Forms.Cursors]::Hand
    $form.Controls.Add($button)
    return $button
}

$openApp = New-Button "Open Elosense" 24 125 275 52 $true
$openObsidian = New-Button "Open in Obsidian" 315 125 275 52 $false
$openFolder = New-Button "Open dictionary folder" 24 187 275 44 $false
$openGuide = New-Button "How to add a word" 315 187 275 44 $false

$amountLabel = New-Object System.Windows.Forms.Label
$amountLabel.Text = "Words per import"
$amountLabel.ForeColor = $muted
$amountLabel.AutoSize = $true
$amountLabel.Location = New-Object System.Drawing.Point(27, 252)
$form.Controls.Add($amountLabel)

$amount = New-Object System.Windows.Forms.NumericUpDown
$amount.Minimum = 100
$amount.Maximum = 50000
$amount.Increment = 500
$amount.Value = 1000
$amount.Location = New-Object System.Drawing.Point(155, 249)
$amount.Size = New-Object System.Drawing.Size(100, 28)
$amount.BackColor = $panel
$amount.ForeColor = $text
$amount.BorderStyle = "FixedSingle"
$form.Controls.Add($amount)

$addWords = New-Button "Add words from WordNet" 24 290 275 52 $true
$reindex = New-Button "Reindex dictionary" 315 290 275 52 $false

$log = New-Object System.Windows.Forms.TextBox
$log.Multiline = $true
$log.ReadOnly = $true
$log.ScrollBars = "Vertical"
$log.Location = New-Object System.Drawing.Point(24, 360)
$log.Size = New-Object System.Drawing.Size(566, 150)
$log.BackColor = [System.Drawing.Color]::FromArgb(12, 12, 15)
$log.ForeColor = $muted
$log.BorderStyle = "FixedSingle"
$log.Font = New-Object System.Drawing.Font("Consolas", 9)
$form.Controls.Add($log)

$script:job = $null
$script:timer = New-Object System.Windows.Forms.Timer
$script:timer.Interval = 500

function Set-Busy($busy) {
    foreach ($control in @($openApp, $openObsidian, $openFolder, $openGuide, $addWords, $reindex, $amount)) {
        $control.Enabled = -not $busy
    }
}

function Update-EntryCount {
    try {
        $count = (Get-ChildItem $dictionary -Recurse -File -Filter *.md -Force |
            Where-Object { $_.FullName -notmatch '\\\.obsidian\\' }).Count
        $status.Text = "$count entries · $dictionary"
    } catch {
        $status.Text = "Dictionary: $dictionary"
    }
}

function Start-Worker($label, $action, $limit) {
    if ($script:job) { return }
    Set-Busy $true
    $status.Text = $label
    $log.AppendText("`r`n> $label`r`n")
    $script:job = Start-Job -ScriptBlock {
        param($root, $python, $cli, $db, $action, $limit)
        Set-Location $root
        if ($action -eq "add") {
            & $python "tools/import_wordnet.py" "--limit" $limit 2>&1
            if ($LASTEXITCODE -ne 0) { return }
        }
        & $cli "index" "--dict" (Join-Path $root "dictionary") "--db" $db 2>&1
    } -ArgumentList $root, $python, $cli, $db, $action, $limit
    $script:timer.Start()
}

$openApp.Add_Click({
    $existing = Get-Process elosense-desktop -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($existing) {
        $shell = New-Object -ComObject WScript.Shell
        [void]$shell.AppActivate($existing.Id)
        $status.Text = "Elosense is already running"
        return
    }
    if (Test-Path $app) {
        Start-Process -FilePath $app -WorkingDirectory $root
        $status.Text = "Elosense launched"
    } else {
        [System.Windows.Forms.MessageBox]::Show("The release app is missing.`n`n$app", "Elosense")
    }
})

$openObsidian.Add_Click({
    Start-Process "obsidian://open?vault=dictionary"
    $status.Text = "Opening Obsidian vault"
})

$openFolder.Add_Click({
    Start-Process explorer.exe $dictionary
})

$openGuide.Add_Click({
    Start-Process (Join-Path $root "HOW-TO-ADD-WORDS.md")
})

$addWords.Add_Click({
    Start-Worker "Importing $($amount.Value) words and reindexing..." "add" ([int]$amount.Value)
})

$reindex.Add_Click({
    Start-Worker "Reindexing dictionary..." "reindex" 0
})

$script:timer.Add_Tick({
    if (-not $script:job) { return }
    if ($script:job.State -in @("Running", "NotStarted")) { return }

    $script:timer.Stop()
    $output = Receive-Job $script:job -ErrorAction SilentlyContinue | Out-String
    Remove-Job $script:job -Force
    $script:job = $null
    if ($output.Trim()) { $log.AppendText($output.TrimEnd() + "`r`n") }
    Set-Busy $false
    Update-EntryCount
})

$form.Add_Shown({
    Update-EntryCount
})

$form.Add_FormClosing({
    if ($script:job) {
        Stop-Job $script:job -ErrorAction SilentlyContinue
        Remove-Job $script:job -Force -ErrorAction SilentlyContinue
    }
})

[void]$form.ShowDialog()
