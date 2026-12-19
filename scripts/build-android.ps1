# Build locally with Android SDK 35, NDK 27.0.12077973, JDK 17+ and Cargo.
# Only apksigner and keytool receive the signing password. Gradle builds unsigned.
[CmdletBinding()]
param(
    [ValidateSet('universal','arm64-v8a','armeabi-v7a','x86_64')]
    [string]$Abi = 'universal',
    [switch]$CreateKey,
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$targets = [ordered]@{
    'arm64-v8a'='aarch64-linux-android'
    'armeabi-v7a'='armv7-linux-androideabi'
    'x86_64'='x86_64-linux-android'
}
$selected = if ($Abi -eq 'universal') { $targets.Keys } else { $Abi }
$abis = $selected -join ','
$keyDirectory = Join-Path $env:USERPROFILE '.android\GitHubTurbo'
$keyFile = Join-Path $keyDirectory 'release.p12'
$passwordFile = Join-Path $keyDirectory 'release.dpapi'
$oldJava = $env:JAVA_HOME
$oldSdk = $env:ANDROID_HOME
$oldSecret = $env:TURBO_SIGN_PASSWORD
$oldStore = $env:TURBO_SIGN_STORE
Push-Location $root
try {
    if (!$env:ANDROID_HOME) { $env:ANDROID_HOME = $env:ANDROID_SDK_ROOT }
    if (!$env:ANDROID_HOME) { throw 'Set ANDROID_HOME to the Android SDK directory.' }
    if (!$env:JAVA_HOME) { $env:JAVA_HOME = Join-Path $env:ProgramFiles 'Android\Android Studio\jbr' }
    $keytool = Join-Path $env:JAVA_HOME 'bin\keytool.exe'
    $tools = Join-Path $env:ANDROID_HOME 'build-tools\35.0.0'
    $align = Join-Path $tools 'zipalign.exe'
    $sign = Join-Path $tools 'apksigner.bat'
    foreach ($tool in $keytool, $align, $sign) {
        if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw "Required tool not found $tool" }
    }
    if ($oldStore -or $oldSecret) {
        if (!$oldSecret -or !$oldStore -or $CreateKey) {
            throw 'Provide both TURBO_SIGN_STORE and TURBO_SIGN_PASSWORD, or use the local key.'
        }
        $keyFile = (Resolve-Path -LiteralPath $oldStore).Path
    } elseif (!$CreateKey -and (!(Test-Path -LiteralPath $keyFile) -or !(Test-Path -LiteralPath $passwordFile))) {
        throw 'No local signing key. On the first build use -CreateKey, or supply an existing signing key.'
    }
    $env:TURBO_SIGN_PASSWORD = $null
    $env:TURBO_SIGN_STORE = $null
    $installed = rustup target list --installed
    if ($LASTEXITCODE) { throw 'Rustup is required.' }
    foreach ($arch in $selected) {
        $triple = $targets[$arch]
        if ($installed -notcontains $triple) { throw "Missing Android target. Run rustup target add $triple" }
    }
    $tasks = @('-p','android','--console=plain',"-PturboAbis=$abis",
               ':app:assembleRelease',':app:testReleaseUnitTest',':app:lintRelease')
    if ($Offline) { $tasks += '--offline' }
    & .\android\gradlew.bat @tasks
    if ($LASTEXITCODE) { throw 'Android build or tests failed' }
    $out = Join-Path $root 'android\app\build\outputs\apk\release'
    $meta = Get-Content -LiteralPath (Join-Path $out 'output-metadata.json') -Raw | ConvertFrom-Json
    $package = $meta.elements[0]
    if ($meta.applicationId -ne 'io.github.candytek.turbo' -or $package.outputFile -ne 'app-release-unsigned.apk') {
        throw 'Unexpected Android application ID or output file.'
    }
    $unsigned = Join-Path $out $package.outputFile
    $signed = Join-Path $out "turbo-signed-$Abi.apk"
    python android/verify_apk.py $unsigned $abis
    if ($LASTEXITCODE) { throw 'Unverified native libraries.' }

    if ($oldSecret) {
        $env:TURBO_SIGN_PASSWORD = $oldSecret
    } else {
        if ($CreateKey) {
            if ((Test-Path -LiteralPath $keyFile) -or (Test-Path -LiteralPath $passwordFile)) {
                throw "A local signing identity already exists in $keyDirectory. Omit -CreateKey to reuse it."
            }
            New-Item -Path $keyDirectory -ItemType Directory -Force | Out-Null
            $random = [byte[]]::new(36)
            $generator = [Security.Cryptography.RandomNumberGenerator]::Create()
            try { $generator.GetBytes($random) } finally { $generator.Dispose() }
            $env:TURBO_SIGN_PASSWORD = [Convert]::ToBase64String($random)
            [Array]::Clear($random,0,$random.Length)
            $secure = ConvertTo-SecureString $env:TURBO_SIGN_PASSWORD -AsPlainText -Force
            # Save the protected password before generating the non-reproducible key.
            $protected = ConvertFrom-SecureString $secure
            $file = [IO.File]::Open($passwordFile,[IO.FileMode]::CreateNew)
            try {
                $encoded = [Text.Encoding]::ASCII.GetBytes($protected)
                $file.Write($encoded,0,$encoded.Length)
            } finally { $file.Dispose() }
            & $keytool -genkeypair -alias githubturbo -keyalg RSA -keysize 3072 -validity 10000 -storetype PKCS12 -keystore $keyFile -dname 'CN=GitHubTurbo Local Android Build' -storepass:env TURBO_SIGN_PASSWORD -keypass:env TURBO_SIGN_PASSWORD -noprompt
            if ($LASTEXITCODE) { throw "Could not create local signing identity in $keyDirectory." }
        } else {
            $secure = ConvertTo-SecureString (Get-Content -LiteralPath $passwordFile -Raw)
            $env:TURBO_SIGN_PASSWORD = [Net.NetworkCredential]::new('', $secure).Password
        }
    }
    & $sign sign --ks $keyFile --ks-key-alias githubturbo --ks-pass env:TURBO_SIGN_PASSWORD --key-pass env:TURBO_SIGN_PASSWORD --v4-signing-enabled false --out $signed $unsigned
    if ($LASTEXITCODE) { throw 'APK signing failed' }
    $env:TURBO_SIGN_PASSWORD = $null
    & $sign verify --verbose --print-certs $signed
    if ($LASTEXITCODE) { throw 'APK signature verification failed' }
    & $align -c -P 16 4 $signed
    if ($LASTEXITCODE) { throw 'APK alignment verification failed' }
    python android/verify_apk.py $signed $abis
    if ($LASTEXITCODE) { throw 'Signed APK verification failed.' }
    $directory = Join-Path $root 'packages'
    New-Item -Path $directory -ItemType Directory -Force | Out-Null
    $name = "GitHubTurbo-$($package.versionName)-android-$Abi.apk"
    $target = Join-Path $directory $name
    Copy-Item -LiteralPath $signed -Destination $target -Force
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $target).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$target.sha256", "$hash  $name" + [Environment]::NewLine, [Text.Encoding]::ASCII)
    Write-Host $target
    Write-Host "SHA256 $hash"
} finally {
    $env:TURBO_SIGN_PASSWORD = $oldSecret
    $env:TURBO_SIGN_STORE = $oldStore
    $env:JAVA_HOME = $oldJava
    $env:ANDROID_HOME = $oldSdk
    Pop-Location
}
