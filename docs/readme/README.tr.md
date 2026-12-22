<p align="center">
  <img src="../../assets/logo.svg" width="112" height="112" alt="RustWTM">
</p>

<h1 align="center">RustWTM</h1>

<p align="center"><b>Windows için, geçmişte ne olduğunu da gösteren ve bilgisayarınızı akıcı tutan görev yöneticisi.</b></p>

<p align="center"><a href="../../README.md">English</a> · <b>Türkçe</b> · <a href="../../docs/readme/README.zh-CN.md">简体中文</a></p>

<p align="center">
  <a href="https://github.com/rustwtm/rustwtm/releases/latest"><img src="https://img.shields.io/github/v/release/rustwtm/rustwtm" alt="Latest release"></a>
  <a href="https://github.com/rustwtm/rustwtm/releases"><img src="https://img.shields.io/github/downloads/rustwtm/rustwtm/total" alt="Downloads"></a>
  <a href="https://github.com/rustwtm/rustwtm/actions/workflows/ci.yml"><img src="https://github.com/rustwtm/rustwtm/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT"></a>
</p>

<p align="center">
  <a href="https://github.com/rustwtm/rustwtm/releases/latest"><b>İndir</b></a> ·
  <a href="https://rustwtm.com">Web sitesi</a> ·
  <a href="../../CHANGELOG.md">Değişiklikler</a> ·
  <a href="../../docs/screenshots.md">Ekran görüntüleri</a>
</p>

![RustWTM genel bakış: CPU, bellek, GPU, disk ve ağ; altında en yoğun uygulamalar](../../screenshots/overview.png)

Bilgisayarınızın şu an ne yaptığını görün, yavaşladığı ana geri dönün, bir
dosyayı ya da portu hangi programın tuttuğunu bulun. İsterseniz RustWTM sizi
yavaşlatan programları sınırlar; siz açana kadar yalnızca izler.

Ücretsiz, açık kaynak ve Rust ile yazıldı. Reklam ve kullanım telemetrisi yok.

## Özellikler

<table>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/processes.webp"><img src="../../docs/media/processes.webp" alt="Liste, ağaç ya da uygulamaya göre gruplu. Ada, PID’ye, yola veya komut satırına göre arayın; iş parçacıklarını, tanıtıcıları, modülleri ve bekleme zincirlerini inceleyin."></a><br><b>İşlemler</b><br>Liste, ağaç ya da uygulamaya göre gruplu. Ada, PID’ye, yola veya komut satırına göre arayın; iş parçacıklarını, tanıtıcıları, modülleri ve bekleme zincirlerini inceleyin.</td>
<td width="50%" valign="top"><a href="../../docs/media/incidents.webp"><img src="../../docs/media/incidents.webp" alt="Grafikte bir ana tıklayın, o sırada hangi programların yoğun olduğunu görün. RustWTM hizmeti en fazla 7 günü saklar."></a><br><b>Geçmişe dönün</b><br>Grafikte bir ana tıklayın, o sırada hangi programların yoğun olduğunu görün. RustWTM hizmeti en fazla 7 günü saklar.</td>
</tr>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/file-owners.webp"><img src="../../docs/media/file-owners.webp" alt="Dosyayı veya klasörü pencereye bırakın; onu tutan programlar listelensin."></a><br><b>Bu dosyayı kim kullanıyor?</b><br>Dosyayı veya klasörü pencereye bırakın; onu tutan programlar listelensin.</td>
<td width="50%" valign="top"><a href="../../docs/media/ports.webp"><img src="../../docs/media/ports.webp" alt="Portun arkasındaki programı bulun, kimlerin erişebildiğini görün, portu boşaltın."></a><br><b>3000 portunda ne var?</b><br>Portun arkasındaki programı bulun, kimlerin erişebildiğini görün, portu boşaltın.</td>
</tr>
<tr>
<td width="50%" valign="top"><a href="../../docs/media/performance.webp"><img src="../../docs/media/performance.webp" alt="Çekirdek çekirdek CPU, bellek, GPU motorları, her disk ve ağ bağdaştırıcısı; hepsi ortak bir zaman çizgisinde."></a><br><b>Performans</b><br>Çekirdek çekirdek CPU, bellek, GPU motorları, her disk ve ağ bağdaştırıcısı; hepsi ortak bir zaman çizgisinde.</td>
<td width="50%" valign="top"><b>Dahası</b>

- [Uygulama başına sınırlar](../../docs/configuration.md): CPU ve bellek bütçeleri, kurallar
- [Çekirdek yerleşimi](../../docs/core-placement.md) ve [uygulamaya özel güç planı](../../docs/app-power.md)
- Desteklenen donanımda [sıcaklık, fan ve fan eğrileri](../../docs/hardware.md)
- Uyarılarıyla [Docker kapsayıcıları](../../docs/docker.md)
- [Başlangıç, hizmetler, yüklü uygulamalar](../../docs/inventory-app-management.md), disk kullanımı ve temizlik
- Masaüstü monitörü ve tepside sayı simgeleri
- [Ctrl+Shift+Esc](../../docs/task-manager.md) RustWTM’i açabilir
- [Komut satırı, yapay zekâ istemcileri için MCP sunucusu](../../docs/usage.md#cli) ve [Telegram raporları](../../docs/telegram.md)
- [27 dil](../../docs/localization.md)

</td>
</tr>
</table>

<sub>Kayıtlar gerçek arayüzü uydurma verilerle gösterir. Bağlantı verilen belgeler İngilizcedir.</sub>

## Windows Görev Yöneticisi ile karşılaştırma

| | RustWTM | Windows Görev Yöneticisi |
|---|---|---|
| Geçmiş kullanım | En fazla 7 gün geriye, geçmiş anlardaki en yoğun programlar; varsayılan 30 günlük uygulama geçmişi | Grafikler son 60 saniyeyi kapsar |
| Kullanımdaki dosya | Dosya veya klasörü tutan programları listeler | — |
| Portlar ve bağlantılar | Programa göre listeler; IPv4 TCP bağlantılarını kapatır | — |
| Disk sağlığı | Disk bildiriyorsa SMART ve NVMe sağlığı | — |
| CPU sıcaklığı | Var; [PawnIO sürücüsü](../../docs/hardware.md) ve desteklenen donanım gerekir | — |
| Sınırlar | Uygulama başına CPU ve bellek bütçesi, kurallar, çekirdek yerleşimi | Elle öncelik, benzeşim ve verimlilik modu |
| Sızıntı bulma | Belleği, tanıtıcıları veya iş parçacıkları sürekli artan uygulamaları bildirir | — |
| Windows ile gelir | Hayır, ayrıca indirilir | Evet |

## Kurulum

64 bit Windows 10 1809 veya üstü ya da Windows 11.
[GitHub Releases](https://github.com/rustwtm/rustwtm/releases/latest) sayfasından iki yol:

- **MSI**: uygulamayı ve geçmişi kaydedip sınırları uygulayan hizmeti kurar.
  Yönetici onayı ister.
- **ZIP**: açın ve `rustwtm.exe` dosyasını çalıştırın. Hiçbir şey kurulmaz.

Sürümler henüz kod imzalı değil; Windows SmartScreen uyarabilir.
[İndirmeyi doğrulama ve kaldırma](../../docs/installation.md) ·
[Kullanım](../../docs/usage.md) · [Güvenlik](../../SECURITY.md) ·
[Katkı](../../CONTRIBUTING.md)

## Lisans

[MIT](../../LICENSE). Geliştiren: [OXOGNET OÜ](https://oxog.net), Estonya.
