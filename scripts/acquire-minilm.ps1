param(
    [switch]$VerifyOnly,
    [switch]$RefreshManifest
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$repositoryRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$acquisitionRoot = Join-Path $repositoryRoot 'target\model-acquisition'
$modelRoot = Join-Path $acquisitionRoot 'sentence-transformers--all-MiniLM-L6-v2'
$manifestPath = Join-Path $repositoryRoot 'docs\minilm-manifest.json'
$repository = 'sentence-transformers/all-MiniLM-L6-v2'
$revision = '1110a243fdf4706b3f48f1d95db1a4f5529b4d41'
$licenseRevision = '8a04f0303d95c4f932210b118588c662665bd383'

if ($VerifyOnly -and -not (Test-Path -LiteralPath $manifestPath)) {
    throw "Pinned manifest is required for verification: $manifestPath."
}

$assets = @(
    [pscustomobject]@{
        Path = 'onnx/model_quint8_avx2.onnx'
        Bytes = 23046789L
        Sha256 = 'b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21'
        GitBlob = $null
        Url = "https://huggingface.co/$repository/resolve/$revision/onnx/model_quint8_avx2.onnx?download=true"
    },
    [pscustomobject]@{
        Path = 'tokenizer.json'
        Bytes = 466247L
        Sha256 = 'be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037'
        GitBlob = 'cb202bfe2e3c98645018a6d12f182a434c9d3e02'
        Url = "https://huggingface.co/$repository/resolve/$revision/tokenizer.json?download=true"
    },
    [pscustomobject]@{
        Path = 'tokenizer_config.json'
        Bytes = 350L
        Sha256 = 'acb92769e8195aabd29b7b2137a9e6d6e25c476a4f15aa4355c233426c61576b'
        GitBlob = 'c79f2b6a0cea6f4b564fed1938984bace9d30ff0'
        Url = "https://huggingface.co/$repository/resolve/$revision/tokenizer_config.json?download=true"
    },
    [pscustomobject]@{
        Path = 'special_tokens_map.json'
        Bytes = 112L
        Sha256 = '303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3'
        GitBlob = 'e7b0375001f109a6b8873d756ad4f7bbb15fbaa5'
        Url = "https://huggingface.co/$repository/resolve/$revision/special_tokens_map.json?download=true"
    },
    [pscustomobject]@{
        Path = 'vocab.txt'
        Bytes = 231508L
        Sha256 = '07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3'
        GitBlob = 'fb140275c155a9c7c5a3b3e0e77a9e839594a938'
        Url = "https://huggingface.co/$repository/resolve/$revision/vocab.txt?download=true"
    },
    [pscustomobject]@{
        Path = 'config.json'
        Bytes = 612L
        Sha256 = '953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41'
        GitBlob = '72b987fd805cfa2b58c4c8c952b274a11bfd5a00'
        Url = "https://huggingface.co/$repository/resolve/$revision/config.json?download=true"
    },
    [pscustomobject]@{
        Path = 'modules.json'
        Bytes = 349L
        Sha256 = '84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf'
        GitBlob = '952a9b81c0bfd99800fabf352f69c7ccd46c5e43'
        Url = "https://huggingface.co/$repository/resolve/$revision/modules.json?download=true"
    },
    [pscustomobject]@{
        Path = '1_Pooling/config.json'
        Bytes = 190L
        Sha256 = '4be450dde3b0273bb9787637cfbd28fe04a7ba6ab9d36ac48e92b11e350ffc23'
        GitBlob = 'd1514c3162bbe87b343f565fadc62e6c06f04f03'
        Url = "https://huggingface.co/$repository/resolve/$revision/1_Pooling/config.json?download=true"
    },
    [pscustomobject]@{
        Path = 'README.md'
        Bytes = 10502L
        Sha256 = 'dcd602d2fd35c203a247304a06fec6654a12f7941b739f9221a064fe8dc3b7f0'
        GitBlob = '44af2e3b0fa3a0b6239e48422972bf755f28fde0'
        Url = "https://huggingface.co/$repository/resolve/$revision/README.md?download=true"
    },
    [pscustomobject]@{
        Path = 'legal/Apache-2.0.txt'
        Bytes = 10280L
        Sha256 = '074e6e32c86a4c0ef8b3ed25b721ca23aca83df277cd88106ef7177c354615ff'
        GitBlob = '137069b823873b8bcf42979bcf8e9371052d26a2'
        Url = "https://raw.githubusercontent.com/spdx/license-list-data/$licenseRevision/text/Apache-2.0.txt"
    }
)

if ($VerifyOnly) {
    $pinnedManifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    $expectedTotal = [long](($assets | Measure-Object -Property Bytes -Sum).Sum)
    if ($pinnedManifest.identity.repository -ne $repository -or
        $pinnedManifest.identity.immutable_revision -ne $revision -or
        [long]$pinnedManifest.package_size_bytes -ne $expectedTotal -or
        $pinnedManifest.artifacts.Count -ne $assets.Count) {
        throw 'Pinned manifest identity, package size, or artifact count does not match the acquisition pins.'
    }
    foreach ($asset in $assets) {
        $entries = @($pinnedManifest.artifacts | Where-Object { $_.path -eq $asset.Path })
        if ($entries.Count -ne 1 -or
            [long]$entries[0].byte_len -ne $asset.Bytes -or
            $entries[0].sha256 -ne $asset.Sha256 -or
            $entries[0].source_url -ne $asset.Url -or
            $entries[0].git_blob_sha1 -ne $asset.GitBlob) {
            throw "Pinned manifest entry does not match acquisition pins: $($asset.Path)."
        }
    }
}

function Get-ExpectedManifestHash([string]$relativePath) {
    if (-not (Test-Path -LiteralPath $manifestPath)) {
        return $null
    }

    $existingManifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    $entry = @($existingManifest.artifacts | Where-Object { $_.path -eq $relativePath })
    if ($entry.Count -ne 1 -or $entry[0].sha256 -notmatch '^[0-9a-f]{64}$') {
        throw "Existing manifest lacks exactly one valid SHA-256 for $relativePath."
    }
    return $entry[0].sha256
}

function Get-GitBlob([string]$path) {
    $blob = (& git -C $repositoryRoot hash-object -- $path).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Unable to calculate Git blob identity for $path."
    }
    return $blob
}

function Test-SourcePrefix([string]$path, [string]$url) {
    $localInfo = Get-Item -LiteralPath $path
    if ($localInfo.Length -le 0) {
        return $false
    }

    $prefixLength = [Math]::Min([long]4096, [long]$localInfo.Length)
    $prefixPath = Join-Path $acquisitionRoot ('.prefix-' + [Guid]::NewGuid().ToString('N') + '.bin')
    try {
        & curl.exe --fail --location --silent --show-error --connect-timeout 60 --max-time 300 --range "0-$($prefixLength - 1)" --output $prefixPath $url
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $prefixPath)) {
            return $false
        }

        $localStream = [IO.File]::OpenRead($path)
        $remoteStream = [IO.File]::OpenRead($prefixPath)
        try {
            $localBytes = New-Object byte[] ([int]$prefixLength)
            $remoteBytes = New-Object byte[] ([int]$prefixLength)
            $localRead = $localStream.Read($localBytes, 0, $localBytes.Length)
            $remoteRead = $remoteStream.Read($remoteBytes, 0, $remoteBytes.Length)
            if ($localRead -ne $localBytes.Length -or $remoteRead -ne $remoteBytes.Length) {
                return $false
            }
            for ($index = 0; $index -lt $localBytes.Length; $index++) {
                if ($localBytes[$index] -ne $remoteBytes[$index]) {
                    return $false
                }
            }
            return $true
        }
        finally {
            $localStream.Dispose()
            $remoteStream.Dispose()
        }
    }
    finally {
        if (Test-Path -LiteralPath $prefixPath) {
            Remove-Item -LiteralPath $prefixPath -Force
        }
    }
}

function Assert-Artifact([object]$asset, [string]$path) {
    $actualBytes = (Get-Item -LiteralPath $path).Length
    if ($actualBytes -ne $asset.Bytes) {
        throw "Length mismatch for $($asset.Path): expected $($asset.Bytes), got $actualBytes."
    }

    $actualSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
    $expectedSha = Get-ExpectedManifestHash $asset.Path
    if ($asset.Sha256 -and $actualSha -ne $asset.Sha256) {
        throw "Pinned SHA-256 mismatch for $($asset.Path); refusing promotion."
    }
    if ($expectedSha -and $actualSha -ne $expectedSha) {
        throw "Manifest SHA-256 mismatch for $($asset.Path); refusing promotion."
    }
    if ($asset.GitBlob -and (Get-GitBlob $path) -ne $asset.GitBlob) {
        throw "Pinned Git object mismatch for $($asset.Path); refusing promotion."
    }
    return $actualSha
}

function Get-VerifiedAsset([object]$asset) {
    $relativePath = $asset.Path.Replace('/', [IO.Path]::DirectorySeparatorChar)
    $finalPath = Join-Path $modelRoot $relativePath
    $partPath = "$finalPath.part"
    $parentPath = Split-Path -Parent $finalPath
    New-Item -ItemType Directory -Force -Path $parentPath | Out-Null

    if (Test-Path -LiteralPath $finalPath) {
        if ((Get-Item -LiteralPath $finalPath).Length -eq $asset.Bytes) {
            $sha = Assert-Artifact $asset $finalPath
            return [pscustomobject]@{ Asset = $asset; Path = $finalPath; Sha256 = $sha }
        }
    }
    if ($VerifyOnly) {
        throw "Verified complete asset is missing or has the wrong length: $finalPath."
    }

    if (-not (Test-Path -LiteralPath $partPath)) {
        $candidates = @()
        if (Test-Path -LiteralPath $finalPath) {
            $candidates += $finalPath
        }
        if ($asset.Path -eq 'onnx/model_quint8_avx2.onnx') {
            $legacyPath = Join-Path $acquisitionRoot 'minilm-onnx.tmp'
            if (Test-Path -LiteralPath $legacyPath) {
                $candidates += $legacyPath
            }
        }

        $compatible = @()
        foreach ($candidatePath in $candidates) {
            if ((Get-Item -LiteralPath $candidatePath).Length -lt $asset.Bytes -and (Test-SourcePrefix $candidatePath $asset.Url)) {
                $compatible += $candidatePath
            }
        }
        if ($compatible.Count -gt 0) {
            $sourcePath = $compatible | Sort-Object { (Get-Item -LiteralPath $_).Length } -Descending | Select-Object -First 1
            if ($sourcePath -ne $partPath) {
                Move-Item -LiteralPath $sourcePath -Destination $partPath
                Write-Verbose "Resuming byte-prefix-verified partial: $($asset.Path) ($((Get-Item -LiteralPath $partPath).Length) bytes)"
            }
        }
    }

    if (Test-Path -LiteralPath $finalPath) {
        throw "Unverified destination already exists; preserving it and refusing overwrite: $finalPath."
    }
    if (Test-Path -LiteralPath $partPath) {
        if (-not (Test-SourcePrefix $partPath $asset.Url)) {
            throw "Existing .part does not match the pinned source prefix; preserving it: $partPath."
        }
    }

    $completed = $false
    for ($attempt = 1; $attempt -le 8; $attempt++) {
        Write-Verbose "Downloading $($asset.Path), attempt $attempt of 8."
        & curl.exe --fail --location --silent --show-error --continue-at - --connect-timeout 120 --max-time 604800 --retry 2 --retry-delay 15 --retry-max-time 604800 --output $partPath $asset.Url
        if ($LASTEXITCODE -eq 0) {
            $completed = $true
            break
        }
        if ($attempt -lt 8) {
            Start-Sleep -Seconds 20
        }
    }
    if (-not $completed) {
        throw "Download failed after bounded retries; partial retained for resume: $partPath."
    }

    $sha = Assert-Artifact $asset $partPath
    if (Test-Path -LiteralPath $finalPath) {
        throw "Destination appeared during acquisition; preserving both files: $finalPath."
    }
    Move-Item -LiteralPath $partPath -Destination $finalPath
    Write-Verbose "Verified and promoted $($asset.Path), SHA-256=$sha."
    return [pscustomobject]@{ Asset = $asset; Path = $finalPath; Sha256 = $sha }
}

New-Item -ItemType Directory -Force -Path $acquisitionRoot | Out-Null
New-Item -ItemType Directory -Force -Path $modelRoot | Out-Null

$verified = @()
foreach ($asset in $assets) {
    $verified += Get-VerifiedAsset $asset
}

$artifactManifest = @(
    foreach ($item in $verified) {
        [pscustomobject]@{
            path = $item.Asset.Path
            byte_len = $item.Asset.Bytes
            sha256 = $item.Sha256
            source_url = $item.Asset.Url
            git_blob_sha1 = $item.Asset.GitBlob
        }
    }
)
$packageBytes = [long](($artifactManifest | Measure-Object -Property byte_len -Sum).Sum)
if ($VerifyOnly) {
    Write-Output "Verified all $($artifactManifest.Count) MiniLM assets against the pinned manifest."
    Write-Output "Complete package size: $packageBytes bytes ($([Math]::Round($packageBytes / 1MB, 4)) MiB)"
    return
}

$manifest = [ordered]@{
    manifest_version = 1
    identity = [ordered]@{
        repository = $repository
        immutable_revision = $revision
        quantized_artifact = 'onnx/model_quint8_avx2.onnx'
    }
    license = [ordered]@{
        identifier = 'Apache-2.0'
        license_text = 'legal/Apache-2.0.txt'
        license_source_revision = $licenseRevision
        model_notice = 'No model-repository NOTICE file was present in the pinned file inventory; README attribution must accompany redistribution.'
    }
    tokenizer = [ordered]@{
        format = 'WordPiece tokenizer.json with matching vocab.txt'
        output_dimension = 384
        max_input_tokens = 128
        maximum_model_positions = 512
        embedded_truncation = 'max_length=128; disable and reject inputs that exceed 128 tokens including special tokens'
        embedded_padding = 'fixed_length=128; disable and construct bounded attention masks explicitly'
        pooling = 'attention-mask mean pooling'
        normalization = 'L2 at the application layer'
        default_truncation = 'reject over-limit input; do not silently truncate'
    }
    cpu_compatibility = [ordered]@{
        architecture = 'x86_64'
        minimum_isa = 'AVX2'
        gate = 'Fail closed unless runtime CPU feature detection confirms AVX2 before loading this artifact; no fallback artifact is bundled.'
        runtime = 'ONNX Runtime 1.31.0 CPU Execution Provider'
    }
    package_size_bytes = $packageBytes
    package_size_mib = [Math]::Round($packageBytes / 1MB, 4)
    artifacts = $artifactManifest
}
$manifestJson = $manifest | ConvertTo-Json -Depth 8
if (Test-Path -LiteralPath $manifestPath) {
    $currentManifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    if ($currentManifest.identity.repository -ne $repository -or $currentManifest.identity.immutable_revision -ne $revision) {
        throw "Existing manifest conflicts with verified assets; preserving it: $manifestPath."
    }
    if ($RefreshManifest) {
        $extraEntries = @($currentManifest.artifacts | Where-Object { $_.path -notin @($artifactManifest | ForEach-Object { $_.path }) })
        if (@($extraEntries | Where-Object { $null -ne $_.path -or $null -ne $_.byte_len -or $null -ne $_.sha256 }).Count -gt 0) {
            throw "Existing manifest contains unrecognized asset entries; preserving it: $manifestPath."
        }
    }
    elseif ([long]$currentManifest.package_size_bytes -ne $packageBytes -or $currentManifest.artifacts.Count -ne $artifactManifest.Count) {
        throw "Existing manifest has an unexpected package size or artifact count; preserving it: $manifestPath."
    }
    foreach ($item in $artifactManifest) {
        $matches = @($currentManifest.artifacts | Where-Object { $_.path -eq $item.path -and $_.sha256 -eq $item.sha256 -and [long]$_.byte_len -eq [long]$item.byte_len })
        if ($matches.Count -ne 1) {
            throw "Existing manifest conflicts with verified asset $($item.path); preserving it."
        }
    }
    if (-not $RefreshManifest) {
        Write-Output "Existing pinned manifest already matches verified assets: $manifestPath"
        Write-Output "Complete package size: $packageBytes bytes ($([Math]::Round($packageBytes / 1MB, 4)) MiB)"
        return
    }
}

$manifestTemporary = "$manifestPath.tmp"
[IO.File]::WriteAllText($manifestTemporary, $manifestJson + [Environment]::NewLine, [System.Text.UTF8Encoding]::new($false))
if (Test-Path -LiteralPath $manifestPath) {
    Move-Item -LiteralPath $manifestTemporary -Destination $manifestPath -Force
}
else {
    Move-Item -LiteralPath $manifestTemporary -Destination $manifestPath
}
Write-Output "MiniLM manifest written: $manifestPath"
Write-Output "Complete package size: $packageBytes bytes ($([Math]::Round($packageBytes / 1MB, 4)) MiB)"
