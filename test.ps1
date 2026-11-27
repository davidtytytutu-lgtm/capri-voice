param(
  [Parameter(Mandatory=$true)]
  [string]$BaseUrl,

  [Parameter(Mandatory=$true)]
  [string]$Token
)

$BaseUrl = $BaseUrl.TrimEnd("/")

Write-Host "== CAPRI VOICE SERVER HEALTH =="
Invoke-RestMethod -Uri "$BaseUrl/health" -Method Get | Format-List

Write-Host "`n== TEST TTS =="
$headers = @{ "x-capri-token" = $Token }
$body = @{ text = "Bonjour David. Capri est en ligne." } | ConvertTo-Json

Invoke-WebRequest `
  -Uri "$BaseUrl/speak" `
  -Method Post `
  -Headers $headers `
  -ContentType "application/json" `
  -Body $body `
  -OutFile ".\capri-test.mp3"

Write-Host "Audio enregistré : .\capri-test.mp3"
