#!/bin/bash
# Builds Wisp on this Mac and puts Wisp.app in this folder.
cd "$(dirname "$0")" || exit 1

wait_and_exit() { echo; read -r -p "Kapatmak için Enter'a bas."; exit "$1"; }
fail() { echo; echo "HATA: $1"; echo "Bu penceredeki yazıların fotoğrafını çekip gönder."; wait_and_exit 1; }

if ! xcode-select -p >/dev/null 2>&1; then
  xcode-select --install
  echo "Apple'ın komut satırı araçları kuruluyor: açılan pencerede 'Yükle'ye bas."
  echo "O kurulum bitince bu dosyayı yeniden çalıştır."
  wait_and_exit 0
fi

[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust kuruluyor..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal || fail "Rust kurulamadı"
  . "$HOME/.cargo/env"
fi

echo "Derleniyor, birkaç dakika sürebilir..."
cargo build --release --locked || fail "Derleme başarısız"

app="Wisp.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" || fail "Uygulama klasörü açılamadı"
cp target/release/wisp "$app/Contents/MacOS/wisp" || fail "Program kopyalanamadı"

work="$(mktemp -d)"
icons="$work/wisp.iconset"
mkdir "$icons"
for size in 16 32 128 256; do
  sips -z $size $size icon.png --out "$icons/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) icon.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/wisp.icns" || echo "Simge yapılamadı, uygulama simgesiz olacak."
rm -rf "$work"

version="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Wisp</string>
  <key>CFBundleIdentifier</key><string>com.myspvp.wisp</string>
  <key>CFBundleExecutable</key><string>wisp</string>
  <key>CFBundleIconFile</key><string>wisp</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSCameraUsageDescription</key><string>Açtığın site kamerayı kullanmak istiyor.</string>
  <key>NSMicrophoneUsageDescription</key><string>Açtığın site mikrofonu kullanmak istiyor.</string>
  <key>NSAppTransportSecurity</key>
  <dict><key>NSAllowsArbitraryLoads</key><true/></dict>
</dict>
</plist>
PLIST
codesign --force --sign - "$app" || fail "Uygulama imzalanamadı"

echo
echo "Hazır: Wisp.app bu klasörde. İstersen Uygulamalar klasörüne sürükle."
open -R "$app"
wait_and_exit 0
