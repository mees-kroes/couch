(function () {
  var langs = (navigator.languages && navigator.languages.length) ? navigator.languages : [navigator.language || 'en'];
  var isNl = false;
  for (var i = 0; i < langs.length; i++) {
    var base = String(langs[i] || '').toLowerCase().split('-')[0];
    if (base === 'nl') { isNl = true; break; }
    if (base === 'en') { isNl = false; break; }
  }
  var host = location.host ? (location.host + '/tv.apk') : (isNl ? 'dit adres met /tv.apk erachter' : 'this address followed by /tv.apk');
  document.getElementById('tv-host').textContent = host;
  if (isNl) {
    document.documentElement.lang = 'nl';
    document.getElementById('dl-btn').textContent = 'Downloaden voor Android';
    document.getElementById('sub').textContent = 'Voor je telefoon en je tv. Hij houdt zichzelf bij.';
    document.getElementById('tv-heading').textContent = 'Op je tv';
    document.getElementById('tv-1').textContent = 'Installeer Downloader uit de Play Store.';
    document.getElementById('tv-2').textContent = 'Typ daarin:';
    document.getElementById('tv-3').textContent = 'Kies Installeren.';
    document.getElementById('iphone-heading').textContent = 'Op een iPhone';
    document.getElementById('iphone-copy').textContent = 'Open Couch in Safari, kies Deel, dan Zet op beginscherm.';
  }
})();
