#!/usr/bin/env node
// Builds all open-licensed sample artwork in site/art/ and writes site/art/CREDITS.md.
// Works without any API key. Downloads raw source pictures to an empty per-item folder
// outside the repository (/tmp/couch-demo-dl/src/<key>/) and processes them only with
// ffmpeg / ffprobe (and rsvg-convert for our own SVG logos).
//
// Usage:
//   node scripts/demo-art.mjs              # fetch missing sources, build all art + logos + CREDITS.md
//   node scripts/demo-art.mjs --logos-only # rebuild the 24 SVG->PNG logos and CREDITS.md
//   node scripts/demo-art.mjs --credits-only # rewrite site/art/CREDITS.md and verify sizes
//   node scripts/demo-art.mjs --check      # verify every file exists, dimensions, <7MB, CREDITS.md sync

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { inflateSync } from 'node:zlib';

const ROOT = new URL('..', import.meta.url).pathname;
const ART_DIR = join(ROOT, 'site/art');
const DL_ROOT = '/tmp/couch-demo-dl/src';
const UA = 'CouchAppDemo/1.0 (https://github.com/couch-demo; couch-demo@example.org)';
const MAX_ART_BYTES = 7_000_000;

const NASA_LICENSE = 'https://www.nasa.gov/nasa-brand-center/images-and-media/';
const NOAA_LICENSE = 'https://oceanexplorer.noaa.gov/about/media-kit/';
const ESA_WEBB_LICENSE = 'https://esawebb.org/copyright/';

// Quality tuning (~80 JPEG quality; keeps full site/art comfortably under 7 MB).
const Q_HERO = '7';
const Q_CLEAN = '5';
const Q_POSTER = '7';
const Q_STILL = '5';

const wmEnc = (s) => encodeURIComponent(s).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);
const wmThumb = (hash, file, w = 1920) =>
  `https://thumb.wikimedia.org/wikipedia/commons/thumb/${hash}/${wmEnc(file)}/${w}px-${wmEnc(file)}`;
const wmSeek = (hash, file, sec, w = 1920) =>
  `https://thumb.wikimedia.org/wikipedia/commons/thumb/${hash}/${wmEnc(file)}/${w}px-seek%3D${sec}-${wmEnc(file)}.jpg`;
const wmOrig = (hash, file) =>
  `https://upload.wikimedia.org/wikipedia/commons/${hash}/${wmEnc(file)}`;
const wmPage = (file) =>
  `https://commons.wikimedia.org/wiki/File:${encodeURIComponent(file).replace(/%2C/g, ',').replace(/%28/g, '(').replace(/%29/g, ')').replace(/%21/g, '!').replace(/%27/g, "'")}`;
const nasaUrl = (id, size = 'large') =>
  `https://images-assets.nasa.gov/image/${id}/${id}~${size}.jpg`;
const nasaPage = (id) => `https://images.nasa.gov/details/${id} (${NASA_LICENSE})`;
const webbUrl = (id, size = 'screen') => `https://cdn.esawebb.org/archives/images/${size}/${id}.jpg`;
const webbPage = (id) => `https://esawebb.org/images/${id}/ (${ESA_WEBB_LICENSE})`;

// All raw visual sources (every source verified CC BY, CC0, or Public domain; no NC/ND/SA).
export const SOURCES = {
  // 1. Elephants Dream (2006)
  'ed-hero': {
    url: wmSeek('a/a2', 'Elephants_Dream_(2006).webm', 410, 1920),
    title: 'Elephants Dream (frame at 6:50)',
    maker: 'Blender Foundation / Orange Open Movie Project',
    licence: 'CC BY 2.5',
    page: wmPage('Elephants_Dream_(2006).webm'),
  },
  'ed-poster': {
    url: wmSeek('a/a2', 'Elephants_Dream_(2006).webm', 95, 1920),
    title: 'Elephants Dream (frame at 1:35)',
    maker: 'Blender Foundation / Orange Open Movie Project',
    licence: 'CC BY 2.5',
    page: wmPage('Elephants_Dream_(2006).webm'),
  },

  // 2. Big Buck Bunny (2008)
  'bbb-hero': {
    url: wmOrig('e/e6', 'Big.Buck.Bunny.-.Landscape.png'),
    title: 'Big Buck Bunny — forest clearing',
    maker: 'Blender Foundation / Peach Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Big.Buck.Bunny.-.Landscape.png'),
  },
  'bbb-poster': {
    url: wmOrig('2/2b', 'Big.Buck.Bunny.-.Frank.Rinky.Gimera.png'),
    title: 'Big Buck Bunny — Frank, Rinky and Gamera',
    maker: 'Blender Foundation / Peach Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Big.Buck.Bunny.-.Frank.Rinky.Gimera.png'),
  },

  // 3. Sintel (2010)
  'sintel-hero': {
    url: wmSeek('f/f1', 'Sintel_movie_4K.webm', 120, 1920),
    title: 'Sintel (frame at 2:00)',
    maker: 'Blender Foundation / Durian Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Sintel_movie_4K.webm'),
  },
  'sintel-poster': {
    url: wmSeek('f/f1', 'Sintel_movie_4K.webm', 620, 1920),
    title: 'Sintel (frame at 10:20)',
    maker: 'Blender Foundation / Durian Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Sintel_movie_4K.webm'),
  },

  // 4. Tears of Steel (2012)
  'tos-hero': {
    url: wmSeek('c/cb', 'Tears_of_Steel_1080p.webm', 580, 1920),
    title: 'Tears of Steel (frame at 9:40)',
    maker: 'Blender Foundation / Mango Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Tears_of_Steel_1080p.webm'),
  },
  'tos-poster': {
    url: wmSeek('c/cb', 'Tears_of_Steel_1080p.webm', 220, 1920),
    title: 'Tears of Steel (frame at 3:40)',
    maker: 'Blender Foundation / Mango Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('Tears_of_Steel_1080p.webm'),
  },

  // 5. Cosmos Laundromat (2015)
  'cosmos-hero': {
    url: wmOrig('9/97', 'Franck_the_caterpillar.jpg'),
    title: 'Cosmos Laundromat — Franck the caterpillar',
    maker: 'Blender Foundation / Gooseberry Open Movie Project',
    licence: 'CC BY 4.0',
    page: wmPage('Franck_the_caterpillar.jpg'),
  },
  'cosmos-poster': {
    url: wmOrig('7/78', 'CosmosLaundromatFranck.jpg'),
    title: 'Cosmos Laundromat — Franck',
    maker: 'Blender Foundation / Gooseberry Open Movie Project',
    licence: 'CC BY 3.0',
    page: wmPage('CosmosLaundromatFranck.jpg'),
  },

  // 6. Glass Half (2015)
  'glass-hero': {
    url: wmThumb('b/bc', 'Glass_Half_-_screenshot-Min_and_Max_artwork_nature.png', 1920),
    title: 'Glass Half — Min and Max in the gallery',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Glass_Half_-_screenshot-Min_and_Max_artwork_nature.png'),
  },
  'glass-poster': {
    url: wmThumb('f/f5', 'Glass_Half_-_screenshot-Max_artwork.png', 1920),
    title: 'Glass Half — Max contemplating art',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Glass_Half_-_screenshot-Max_artwork.png'),
    preCrop: 'crop=ih*0.68:ih:iw*0.22:0',
  },

  // 7. The Daily Dweebs (2017)
  'dweebs-hero': {
    url: wmSeek('b/b2', 'The_Daily_Dweebs_-_Blender_Open_Movie-full_movie.webm', 42, 1920),
    title: 'The Daily Dweebs (frame at 0:42)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('The_Daily_Dweebs_-_Blender_Open_Movie-full_movie.webm'),
  },
  'dweebs-poster': {
    url: wmSeek('b/b2', 'The_Daily_Dweebs_-_Blender_Open_Movie-full_movie.webm', 28, 1920),
    title: 'The Daily Dweebs (frame at 0:28)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('The_Daily_Dweebs_-_Blender_Open_Movie-full_movie.webm'),
  },

  // 8. Hero (2018)
  'hero-hero': {
    url: wmOrig('a/a5', 'Hero_-_screenshot-hero_red_plane.png'),
    title: 'Hero — biplane scene',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Hero_-_screenshot-hero_red_plane.png'),
  },
  'hero-poster': {
    url: wmOrig('e/eb', 'Hero_-_screenshot-hero_blue.png'),
    title: 'Hero — blue cavern scene',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Hero_-_screenshot-hero_blue.png'),
  },

  // 9. Spring (2019)
  'spring-hero': {
    url: wmSeek('a/a5', 'Spring_-_Blender_Open_Movie.webm', 330, 1920),
    title: 'Spring (frame at 5:30)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Spring_-_Blender_Open_Movie.webm'),
  },
  'spring-poster': {
    url: wmSeek('a/a5', 'Spring_-_Blender_Open_Movie.webm', 210, 1920),
    title: 'Spring (frame at 3:30)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Spring_-_Blender_Open_Movie.webm'),
  },

  // 10. Coffee Run (2020)
  'coffee-hero': {
    url: wmOrig('d/dc', 'Coffee_Run_-_screenshot-Location_01_Outisde-Run_1-coffee.png'),
    title: 'Coffee Run — cafe run',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Coffee_Run_-_screenshot-Location_01_Outisde-Run_1-coffee.png'),
  },
  'coffee-poster': {
    url: wmOrig('5/5d', 'Coffee_Run_-_screenshot-Location_08_Family-Run_3-skateboard.png'),
    title: 'Coffee Run — skateboard memory',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Coffee_Run_-_screenshot-Location_08_Family-Run_3-skateboard.png'),
  },

  // 11. Sprite Fright (2021)
  'sprite-hero': {
    url: wmSeek('7/76', 'Sprite_Fright_-_Blender_Open_Movie-full_movie.webm', 140, 1920),
    title: 'Sprite Fright (frame at 2:20)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Sprite_Fright_-_Blender_Open_Movie-full_movie.webm'),
  },
  'sprite-poster': {
    url: wmSeek('7/76', 'Sprite_Fright_-_Blender_Open_Movie-full_movie.webm', 360, 1920),
    title: 'Sprite Fright (frame at 6:00)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Sprite_Fright_-_Blender_Open_Movie-full_movie.webm'),
  },

  // 12. Charge (2022)
  'charge-hero': {
    url: wmSeek('7/7a', 'Charge_-_Blender_Open_Movie-full_movie.webm', 175, 1920),
    title: 'Charge (frame at 2:55)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Charge_-_Blender_Open_Movie-full_movie.webm'),
  },
  'charge-poster': {
    url: wmSeek('7/7a', 'Charge_-_Blender_Open_Movie-full_movie.webm', 115, 1920),
    title: 'Charge (frame at 1:55)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('Charge_-_Blender_Open_Movie-full_movie.webm'),
  },

  // 13. Wing It! (2023)
  'wing-hero': {
    url: wmSeek('3/38', 'WING_IT!_-_Blender_Open_Movie-full_movie.webm', 175, 1920),
    title: 'Wing It! (frame at 2:55)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('WING_IT!_-_Blender_Open_Movie-full_movie.webm'),
  },
  'wing-poster': {
    url: wmSeek('3/38', 'WING_IT!_-_Blender_Open_Movie-full_movie.webm', 65, 1920),
    title: 'Wing It! (frame at 1:05)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('WING_IT!_-_Blender_Open_Movie-full_movie.webm'),
    preCrop: 'crop=ih*0.68:ih:iw*0.10:0',
  },

  // 14. Singularity (2026)
  'singularity-hero': {
    url: wmSeek('f/f2', 'SINGULARITY_-_Blender_Open_Movie-full_movie.webm', 175, 1920),
    title: 'Singularity (frame at 2:55)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('SINGULARITY_-_Blender_Open_Movie-full_movie.webm'),
  },
  'singularity-poster': {
    url: wmSeek('f/f2', 'SINGULARITY_-_Blender_Open_Movie-full_movie.webm', 75, 1920),
    title: 'Singularity (frame at 1:15)',
    maker: 'Blender Foundation / Blender Studio',
    licence: 'CC BY 4.0',
    page: wmPage('SINGULARITY_-_Blender_Open_Movie-full_movie.webm'),
  },

  // 15. Tour of the Moon (2018, NASA Goddard) — cropped center to exclude corner title & scale labels
  'moon-hero': {
    url: wmSeek('c/c3', 'Tour_of_the_Moon_in_4K.webm', 135, 1920),
    title: 'Tour of the Moon in 4K — Tycho Crater (frame at 2:15)',
    maker: 'NASA Goddard Space Flight Center / Ernie Wright & David Ladd',
    licence: 'Public domain',
    page: wmPage('Tour_of_the_Moon_in_4K.webm'),
    preCrop: 'crop=iw*0.72:ih*0.72:iw*0.14:ih*0.14',
  },
  'moon-poster': {
    url: wmSeek('c/c3', 'Tour_of_the_Moon_in_4K.webm', 95, 1920),
    title: 'Tour of the Moon in 4K — lunar highlands (frame at 1:35)',
    maker: 'NASA Goddard Space Flight Center / Ernie Wright & David Ladd',
    licence: 'Public domain',
    page: wmPage('Tour_of_the_Moon_in_4K.webm'),
    preCrop: 'crop=iw*0.84:ih*0.84:iw*0.08:0',
  },

  // 16. A Trip to the Moon (1902, Georges Méliès)
  'trip-hero': {
    url: wmSeek('6/6d', 'Le_Voyage_dans_la_Lune_(1902).webm', 375, 1920),
    title: 'Le Voyage dans la Lune (1902) — lunar capsule landing',
    maker: 'Georges Méliès (Star Film)',
    licence: 'Public domain',
    page: wmPage('Le_Voyage_dans_la_Lune_(1902).webm'),
  },

  // 17. Caminandes (2013–2016)
  'cam-hero': {
    url: wmOrig('d/d9', 'Blender_Foundation_-_Caminandes_-_Episode_3_-_Llamigos_-_Riding_mine_cart_with_Koro_and_Oti_while_carrying_a_red_grape.png'),
    title: 'Caminandes: Llamigos — Koro and Oti in the mine cart',
    maker: 'Blender Foundation / Pablo Vázquez',
    licence: 'CC BY 4.0',
    page: wmPage('Blender_Foundation_-_Caminandes_-_Episode_3_-_Llamigos_-_Riding_mine_cart_with_Koro_and_Oti_while_carrying_a_red_grape.png'),
  },
  'cam-e1': {
    url: wmSeek('d/d0', 'Caminandes-_Llama_Drama_-_Short_Movie.ogv', 46, 1920),
    title: 'Caminandes: Llama Drama (frame at 0:46)',
    maker: 'Pablo Vázquez / Blender Foundation',
    licence: 'CC BY 3.0',
    page: wmPage('Caminandes-_Llama_Drama_-_Short_Movie.ogv'),
  },
  'cam-e2': {
    url: wmOrig('1/14', 'Caminandes_gran_dillama.png'),
    title: 'Caminandes: Gran Dillama — Koro in Patagonia',
    maker: 'Blender Foundation / Pablo Vázquez',
    licence: 'CC BY 3.0',
    page: wmPage('Caminandes_gran_dillama.png'),
  },
  'cam-e3': {
    url: wmOrig('b/b2', 'Blender_Foundation_-_Caminandes_-_Episode_3_-_Llamigos_-_Koro_and_Oti_share_more_food_to_eat_at_night.png'),
    title: 'Caminandes: Llamigos — Koro and Oti at night',
    maker: 'Blender Foundation / Pablo Vázquez',
    licence: 'CC BY 4.0',
    page: wmPage('Blender_Foundation_-_Caminandes_-_Episode_3_-_Llamigos_-_Koro_and_Oti_share_more_food_to_eat_at_night.png'),
  },

  // 18. Orbital Horizon (NASA Earth from Orbit — 16 images)
  'orb-hero': { url: nasaUrl('iss072e159172'), title: 'The aurora borealis blankets the Earth', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('iss072e159172') },
  'orb-1-1': { url: nasaUrl('iss058e005282'), title: "View of the Earth's limb with an aurora", maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('iss058e005282') },
  'orb-1-2': { url: nasaUrl('STS052-23-022'), title: 'Sunrise, Earth Limb', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('STS052-23-022') },
  'orb-1-3': { url: nasaUrl('s32-72-050'), title: "Moon setting over the Earth's limb", maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('s32-72-050') },
  'orb-1-4': { url: nasaUrl('GSFC_20171208_Archive_e002160'), title: 'Lena Delta from Landsat', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e002160') },
  'orb-1-5': { url: nasaUrl('GSFC_20171208_Archive_e001998'), title: 'Cairo and Nile Delta at Night', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e001998') },
  'orb-1-6': { url: nasaUrl('sts043-073-099'), title: 'Eye of Hurricane Fefa, Pacific Ocean', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('sts043-073-099') },
  'orb-1-7': { url: nasaUrl('GSFC_20171208_Archive_e001879', 'orig'), title: 'Ocean Sand, Bahamas', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e001879') },
  'orb-1-8': { url: nasaUrl('GSFC_20171208_Archive_e000110'), title: 'Tikehau Atoll, French Polynesia', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e000110') },
  'orb-1-9': { url: nasaUrl('iss058e005276'), title: 'Lights of Northern European cities', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('iss058e005276') },
  'orb-2-1': { url: nasaUrl('GSFC_20171208_Archive_e001931'), title: 'Great Barrier Reef from orbit', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e001931') },
  'orb-2-2': { url: nasaUrl('iss069e003192'), title: 'The Himalayas and Mount Everest in Nepal', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('iss069e003192') },
  'orb-2-3': { url: nasaUrl('GSFC_20171208_Archive_e002041', 'orig'), title: 'Ice Island calves off Petermann Glacier', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e002041') },
  'orb-2-4': { url: nasaUrl('GSFC_20171208_Archive_e002143'), title: 'Von Karman Cloud Vortices', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e002143') },
  'orb-2-5': { url: nasaUrl('iss073e0429432'), title: 'Mount Etna seen from orbit', maker: 'NASA Johnson Space Center', licence: 'Public domain', page: nasaPage('iss073e0429432') },
  'orb-2-6': { url: nasaUrl('GSFC_20171208_Archive_e000269'), title: 'Cloud waves off the coast of Africa', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e000269') },

  // 19. Iron Meridian (NASA Mars — 10 images)
  'mars-hero': { url: nasaUrl('PIA24937'), title: "A Picture Postcard From Curiosity's Navcams", maker: 'NASA/JPL-Caltech', licence: 'Public domain', page: nasaPage('PIA24937') },
  'mars-1-1': { url: nasaUrl('PIA24744', 'orig'), title: 'Perseverance Drive on the Floor of Jezero Crater', maker: 'NASA/JPL-Caltech', licence: 'Public domain', page: nasaPage('PIA24744'), preCrop: 'crop=iw*0.80:ih*0.62:iw*0.10:ih*0.22' },
  'mars-1-2': { url: nasaUrl('PIA25684'), title: "Looking Back at Perseverance's Second Science Campaign", maker: 'NASA/JPL-Caltech', licence: 'Public domain', page: nasaPage('PIA25684') },
  'mars-1-3': { url: nasaUrl('PIA18610', 'orig'), title: 'Resistant Features in Pahrump Hills Outcrop, Mount Sharp', maker: 'NASA/JPL-Caltech/MSSS', licence: 'Public domain', page: nasaPage('PIA18610') },
  'mars-2-1': { url: nasaUrl('PIA21600', 'orig'), title: 'Windblown Sand in Ganges Chasma, Valles Marineris', maker: 'NASA/JPL-Caltech/University of Arizona', licence: 'Public domain', page: nasaPage('PIA21600') },
  'mars-2-2': { url: nasaUrl('PIA11833'), title: 'Sand Dunes and Ripples in Proctor Crater, Mars', maker: 'NASA/JPL-Caltech/University of Arizona', licence: 'Public domain', page: nasaPage('PIA11833') },
  'mars-2-3': { url: nasaUrl('PIA24420', 'medium'), title: 'Frosty Sand Dunes of Mars', maker: 'NASA/JPL-Caltech/University of Arizona', licence: 'Public domain', page: nasaPage('PIA24420') },
  'mars-3-1': { url: nasaUrl('PIA20434', 'orig'), title: 'Mars Polar Cap Layers', maker: 'NASA/JPL-Caltech/University of Arizona', licence: 'Public domain', page: nasaPage('PIA20434') },
  'mars-3-2': { url: nasaUrl('PIA02982', 'orig'), title: 'Color Mosaic of Olympus Mons', maker: 'NASA/JPL/USGS', licence: 'Public domain', page: nasaPage('PIA02982') },
  'mars-3-3': { url: nasaUrl('PIA19400', 'orig'), title: 'Sunset in Mars Gale Crater', maker: 'NASA/JPL-Caltech/MSSS/Texas A&M Univ.', licence: 'Public domain', page: nasaPage('PIA19400') },

  // 20. Farther Light (NASA Hubble PD + ESA/Webb CC BY 4.0 — 11 images)
  'space-hero': { url: webbUrl('weic2205a', 'large'), title: 'Cosmic Cliffs in the Carina Nebula (Webb NIRCam)', maker: 'NASA, ESA, CSA, STScI', licence: 'CC BY 4.0', page: webbPage('weic2205a') },
  'space-poster': { url: webbUrl('weic2216b'), title: 'Pillars of Creation (Webb NIRCam Full View)', maker: 'NASA, ESA, CSA, STScI', licence: 'CC BY 4.0', page: webbPage('weic2216b') },
  'space-1-1': { url: nasaUrl('GSFC_20171208_Archive_e002076'), title: 'Hubble Landscape in the Carina Nebula', maker: 'NASA, ESA, and the Hubble Heritage Team', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e002076') },
  'space-1-2': { url: webbUrl('weic2513a'), title: "Cat's Paw Nebula (Webb NIRCam)", maker: 'NASA, ESA, CSA, STScI', licence: 'CC BY 4.0', page: webbPage('weic2513a') },
  'space-1-3': { url: nasaUrl('GSFC_20171208_Archive_e001464', 'orig'), title: "Hubble reveals the Ring Nebula's true shape", maker: 'NASA, ESA, C.R. O’Dell', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e001464') },
  'space-1-4': { url: nasaUrl('GSFC_20171208_Archive_e001955'), title: 'Hubble reveals heart of Lagoon Nebula', maker: 'NASA, ESA, STScI', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e001955') },
  'space-2-1': { url: webbUrl('weic2425a'), title: 'NGC 602 (Webb NIRCam and MIRI)', maker: 'ESA/Webb, NASA & CSA, P. Zeidler, E. Sabbi, A. Nota, M. Zamani', licence: 'CC BY 4.0', page: webbPage('weic2425a') },
  'space-2-2': { url: webbUrl('weic2503a'), title: 'Actively forming star system Lynds 483 (Webb NIRCam)', maker: 'NASA, ESA, CSA, STScI', licence: 'CC BY 4.0', page: webbPage('weic2503a') },
  'space-2-3': { url: webbUrl('weic2506a'), title: 'Herbig-Haro 49/50 (Webb NIRCam and MIRI)', maker: 'NASA, ESA, CSA, STScI', licence: 'CC BY 4.0', page: webbPage('weic2506a') },
  'space-2-4': { url: nasaUrl('GSFC_20171208_Archive_e002159'), title: 'Crab Nebula', maker: 'NASA, ESA, J. Hester, A. Loll', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e002159') },
  'space-2-5': { url: nasaUrl('GSFC_20171208_Archive_e000687', 'orig'), title: 'Hubble peeks at a spiral galaxy', maker: 'NASA Goddard Space Flight Center', licence: 'Public domain', page: nasaPage('GSFC_20171208_Archive_e000687') },

  // 21. Fathom Line (NOAA Ocean Exploration Public Domain — 10 images)
  'sea-hero': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/11/swiftia-exserta.jpg', title: 'Deep-sea sea fan coral (Swiftia exserta)', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-1-1': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/12/ex2605-dive02-crinoid.jpg', title: 'Crinoid and octocoral, Cook Islands', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-1-2': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/12/26biopharm_paragorgia.jpg', title: 'Bubblegum coral on San Juan Seamount', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-1-3': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/12/26biopharm_corals-and-sponges.jpg', title: 'Coral and sponge gardens on polymetallic crusts', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-2-1': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/09/ex2502-dive04-0323-pinnoctopus.jpg', title: 'Deep-sea octopus approaching ROV Deep Discoverer', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-2-2': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/09/ex2606-dive01-squatlobster.jpg', title: 'Squat lobster in spiraled coral branches', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-2-3': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/09/ex2606-dive11-seastar.jpg', title: 'Brisingid sea star on volcanic rock', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-3-1': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/02/hafa-adai-chimney.jpg', title: 'Black smoker chimney at Hafa Adai vent field', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-3-2': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/07/at-50-41-casm-venting-closeup.jpg', title: 'Hydrothermal plume from Inferno sulfide chimney', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },
  'sea-3-3': { url: 'https://oceanexplorer.noaa.gov/wp-content/uploads/2026/12/ex2605-dive09-spongeandanemone.jpg', title: 'Deep-sea sponge and anemone', maker: 'NOAA Ocean Exploration', licence: 'Public domain', page: NOAA_LICENSE },

  // 22. Époque of Light (Rijksmuseum Dutch Golden Age paintings — CC0 / Public domain — 10 paintings)
  'art-hero': {
    url: wmThumb('a/a0', 'IJsvermaak_bij_een_stad_Winterlandschap_bij_een_stad,_SK-C-1705.jpg', 1920),
    title: 'Winter Landscape with Ice Skaters near a Town (SK-C-1705)',
    maker: 'Hendrick Avercamp (Rijksmuseum)',
    licence: 'CC0 1.0',
    page: wmPage('IJsvermaak_bij_een_stad_Winterlandschap_bij_een_stad,_SK-C-1705.jpg'),
  },
  'art-poster': {
    url: wmThumb('2/20', 'Johannes_Vermeer_-_Het_melkmeisje_-_Google_Art_Project.jpg', 1920),
    title: 'The Milkmaid (SK-A-2344)',
    maker: 'Johannes Vermeer (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Johannes_Vermeer_-_Het_melkmeisje_-_Google_Art_Project.jpg'),
  },
  'art-1-1': {
    url: wmThumb('5/5a', 'The_Night_Watch_-_HD.jpg', 1920),
    title: 'The Night Watch (SK-C-5)',
    maker: 'Rembrandt van Rijn (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('The_Night_Watch_-_HD.jpg'),
  },
  'art-1-2': {
    url: wmThumb('b/b4', 'Kasteel_Bentheim_Rijksmuseum_SK-A-347.jpeg', 1920),
    title: 'Bentheim Castle (SK-A-347)',
    maker: 'Jacob van Ruisdael (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Kasteel_Bentheim_Rijksmuseum_SK-A-347.jpeg'),
  },
  'art-1-3': {
    url: wmThumb('e/e4', 'De_heilige_familie_bij_avond_Rijksmuseum_SK-A-4119.jpeg', 1920),
    title: 'The Holy Family at Night (SK-A-4119)',
    maker: 'Workshop of Rembrandt (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('De_heilige_familie_bij_avond_Rijksmuseum_SK-A-4119.jpeg'),
  },
  'art-1-4': {
    url: wmThumb('a/a1', 'Abraham_Mignon_-_Flower_still_life_SK-A-267.jpg', 1920),
    title: 'Still Life with Flowers and a Watch (SK-A-267)',
    maker: 'Abraham Mignon (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Abraham_Mignon_-_Flower_still_life_SK-A-267.jpg'),
  },
  'art-2-1': {
    url: wmThumb('6/6d', "'s_Lands_oorlogsschip_'Amsterdam'_voor_de_Westerlaag_op_het_IJ_voor_Amsterdam.,_SK-A-1005.jpg", 1920),
    title: "The Warship 'Amsterdam' on the IJ (SK-A-1005)",
    maker: 'Nicolaas Baur (Rijksmuseum)',
    licence: 'CC0 1.0',
    page: wmPage("'s_Lands_oorlogsschip_'Amsterdam'_voor_de_Westerlaag_op_het_IJ_voor_Amsterdam.,_SK-A-1005.jpg"),
  },
  'art-2-2': {
    url: wmThumb('8/8c', 'Adam_Willaerts_-_Ships_off_a_Rocky_Coast_-_1122_-_Rijksmuseum.jpg', 1920),
    title: 'Ships off a Rocky Coast (SK-A-1927)',
    maker: 'Adam Willaerts (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Adam_Willaerts_-_Ships_off_a_Rocky_Coast_-_1122_-_Rijksmuseum.jpg'),
  },
  'art-2-3': {
    url: wmThumb('7/7d', 'Bosgezicht_Rijksmuseum_SK-A-350.jpeg', 1920),
    title: 'Forest Scene (SK-A-350)',
    maker: 'Jacob van Ruisdael (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Bosgezicht_Rijksmuseum_SK-A-350.jpeg'),
  },
  'art-2-4': {
    url: wmThumb('2/2e', 'Landschap_met_ruïnes_Rijksmuseum_SK-A-3343.jpeg', 1920),
    title: 'Landscape with Ruins (SK-A-3343)',
    maker: 'Jacob van Ruisdael (Rijksmuseum)',
    licence: 'Public domain',
    page: wmPage('Landschap_met_ruïnes_Rijksmuseum_SK-A-3343.jpeg'),
  },

  // 23. Pollen and Wing (Insects & Plants — Public Domain / CC BY — 8 images)
  'bug-hero': {
    url: wmThumb('d/dd', '20220615_Plebejus_idas_02.jpg', 1920),
    title: 'Idas Blue butterfly (Plebejus idas)',
    maker: 'Flocci Nivis',
    licence: 'CC BY 4.0',
    page: wmPage('20220615_Plebejus_idas_02.jpg'),
  },
  'bug-poster': {
    url: wmOrig('2/20', '20220611_Dactylorhiza_04.jpg'),
    title: 'Marsh orchid (Dactylorhiza)',
    maker: 'Flocci Nivis',
    licence: 'CC BY 4.0',
    page: wmPage('20220611_Dactylorhiza_04.jpg'),
  },
  'bug-1-1': {
    url: wmThumb('b/b7', 'Anthophora_montana,_M,_Face,_Larimer_Co,_CO_2013-12-11-11.32.09_ZS_PMax_(11455947763).jpg', 1920),
    title: 'Anthophora montana digger bee macro portrait',
    maker: 'USGS Bee Inventory and Monitoring Lab',
    licence: 'Public domain',
    page: wmPage('Anthophora_montana,_M,_Face,_Larimer_Co,_CO_2013-12-11-11.32.09_ZS_PMax_(11455947763).jpg'),
  },
  'bug-1-2': {
    url: wmThumb('8/86', 'Apple-tree_blossoms_2017_G3.jpg', 1920),
    title: 'Apple-tree blossoms in spring light',
    maker: 'George Chernilevsky',
    licence: 'Public domain',
    page: wmPage('Apple-tree_blossoms_2017_G3.jpg'),
  },
  'bug-1-3': {
    url: wmThumb('f/f8', 'Collops_bipunctatus,_U,_Back,_SD,_Pennington_County_2013-07-15-16.27.08_ZS_PMax_(9345938007).jpg', 1920),
    title: 'Two-spotted soft-winged flower beetle (Collops bipunctatus)',
    maker: 'Sam Droege / USGS Bee Inventory and Monitoring Lab',
    licence: 'Public domain',
    page: wmPage('Collops_bipunctatus,_U,_Back,_SD,_Pennington_County_2013-07-15-16.27.08_ZS_PMax_(9345938007).jpg'),
  },
  'bug-2-1': {
    url: wmThumb('f/ff', 'Brahmaea_wallichii_insulata_(Brahmeid_Moth).jpg', 1920),
    title: 'Owl moth (Brahmaea wallichii insulata)',
    maker: 'Arthur Chapman',
    licence: 'CC BY 2.0',
    page: wmPage('Brahmaea_wallichii_insulata_(Brahmeid_Moth).jpg'),
  },
  'bug-2-2': {
    url: wmThumb('e/e4', '20220526_Harmonia_axyridis_02.jpg', 1920),
    title: 'Harlequin ladybird beetle (Harmonia axyridis)',
    maker: 'Flocci Nivis',
    licence: 'CC BY 4.0',
    page: wmPage('20220526_Harmonia_axyridis_02.jpg'),
  },
  'bug-2-3': {
    url: wmThumb('7/70', 'Diphaglossa_gayi,_f,_side,_chile_2014-08-04-18.17.33_ZS_PMax_(14732584979).jpg', 1920),
    title: 'Andean plasterer bee (Diphaglossa gayi)',
    maker: 'USGS Bee Inventory and Monitoring Lab',
    licence: 'Public domain',
    page: wmPage('Diphaglossa_gayi,_f,_side,_chile_2014-08-04-18.17.33_ZS_PMax_(14732584979).jpg'),
  },

  // 24. Caldera and Ice (Volcanoes & Glaciers — Public Domain / CC BY — 8 images)
  'geo-hero': {
    url: wmThumb('6/6f', 'Tolbachik_(cropped).jpg', 1920),
    title: 'Tolbachik fissure eruption lava flow',
    maker: 'Anton Korablev / Aristeas',
    licence: 'CC BY 4.0',
    page: wmPage('Tolbachik_(cropped).jpg'),
  },
  'geo-poster': {
    url: wmThumb('b/b6', 'Etna_Awakens_on_its_Side.jpg', 1920),
    title: 'Mount Etna volcanic plume',
    maker: 'NASA Earth Observatory / Joshua Stevens',
    licence: 'Public domain',
    page: wmPage('Etna_Awakens_on_its_Side.jpg'),
  },
  'geo-1-1': {
    url: wmThumb('1/12', 'Lava_Finger_(Dec_1,_2014)_(15950671881).jpg', 1920),
    title: 'Kilauea molten lava flow',
    maker: 'U.S. Geological Survey / Hawaiian Volcano Observatory',
    licence: 'Public domain',
    page: wmPage('Lava_Finger_(Dec_1,_2014)_(15950671881).jpg'),
  },
  'geo-1-2': {
    url: wmThumb('e/e6', 'Tavurvur_volcano_edit.jpg', 1920),
    title: 'Tavurvur volcano eruption plume',
    maker: 'Taro Taylor / Richard Bartz',
    licence: 'CC BY 2.0',
    page: wmPage('Tavurvur_volcano_edit.jpg'),
  },
  'geo-1-3': {
    url: wmThumb('0/07', 'Námafjall_in_summer_2009_(2).jpg', 1920),
    title: 'Namafjall geothermal field, Iceland',
    maker: 'Chmee2 / Valtameri',
    licence: 'CC BY 3.0',
    page: wmPage('Námafjall_in_summer_2009_(2).jpg'),
  },
  'geo-2-1': {
    url: wmThumb('7/70', 'Breiðamerkurjökull_glacier,_Iceland,_20240719_1427_2618.jpg', 1920),
    title: 'Breidamerkurjokull glacier front, Iceland',
    maker: 'Jakub Hałun',
    licence: 'CC BY 4.0',
    page: wmPage('Breiðamerkurjökull_glacier,_Iceland,_20240719_1427_2618.jpg'),
  },
  'geo-2-2': {
    url: wmOrig('0/03', 'Glacial_iceberg_in_Argentina.jpg'),
    title: 'Glacial iceberg in Patagonia',
    maker: 'IlyaHaykinson',
    licence: 'CC BY 2.0',
    page: wmPage('Glacial_iceberg_in_Argentina.jpg'),
  },
  'geo-2-3': {
    url: nasaUrl('GSFC_20171208_Archive_e000507'),
    title: 'Malaspina Glacier folded moraines, Alaska',
    maker: 'NASA Goddard Space Flight Center',
    licence: 'Public domain',
    page: nasaPage('GSFC_20171208_Archive_e000507'),
  },
};

// Title artwork plan: each title gets hero (1920x1080), clean (780x439), poster (780x1170), logo (<=500w PNG).
// card is null across the demo because open films exclude their title logos from CC BY; site/js/art.js overlays our logo on clean.
export const TITLES_ART = [
  { slug: 'elephants-dream', hero: 'ed-hero', poster: 'ed-poster' },
  { slug: 'big-buck-bunny', hero: 'bbb-hero', poster: 'bbb-poster' },
  { slug: 'sintel', hero: 'sintel-hero', poster: 'sintel-poster' },
  { slug: 'tears-of-steel', hero: 'tos-hero', poster: 'tos-poster' },
  { slug: 'cosmos-laundromat', hero: 'cosmos-hero', poster: 'cosmos-poster' },
  { slug: 'glass-half', hero: 'glass-hero', poster: 'glass-poster' },
  { slug: 'the-daily-dweebs', hero: 'dweebs-hero', poster: 'dweebs-poster' },
  { slug: 'hero', hero: 'hero-hero', poster: 'hero-poster' },
  { slug: 'spring', hero: 'spring-hero', poster: 'spring-poster' },
  { slug: 'coffee-run', hero: 'coffee-hero', poster: 'coffee-poster' },
  { slug: 'sprite-fright', hero: 'sprite-hero', poster: 'sprite-poster' },
  { slug: 'charge', hero: 'charge-hero', poster: 'charge-poster' },
  { slug: 'wing-it', hero: 'wing-hero', poster: 'wing-poster' },
  { slug: 'singularity', hero: 'singularity-hero', poster: 'singularity-poster' },
  { slug: 'tour-of-the-moon', hero: 'moon-hero', poster: 'moon-poster' },
  { slug: 'a-trip-to-the-moon', hero: 'trip-hero', poster: 'trip-hero' },
  {
    slug: 'caminandes', hero: 'cam-hero', poster: 'cam-e2',
    stills: { '1-1': 'cam-e1', '1-2': 'cam-e2', '1-3': 'cam-e3' },
  },
  {
    slug: 'orbital-horizon', hero: 'orb-hero', poster: 'orb-1-3',
    stills: {
      '1-1': 'orb-1-1', '1-2': 'orb-1-2', '1-3': 'orb-1-3', '1-4': 'orb-1-4', '1-5': 'orb-1-5',
      '1-6': 'orb-1-6', '1-7': 'orb-1-7', '1-8': 'orb-1-8', '1-9': 'orb-1-9',
      '2-1': 'orb-2-1', '2-2': 'orb-2-2', '2-3': 'orb-2-3', '2-4': 'orb-2-4', '2-5': 'orb-2-5', '2-6': 'orb-2-6',
    },
  },
  {
    slug: 'iron-meridian', hero: 'mars-hero', poster: 'mars-2-2',
    stills: {
      '1-1': 'mars-1-1', '1-2': 'mars-1-2', '1-3': 'mars-1-3',
      '2-1': 'mars-2-1', '2-2': 'mars-2-2', '2-3': 'mars-2-3',
      '3-1': 'mars-3-1', '3-2': 'mars-3-2', '3-3': 'mars-3-3',
    },
  },
  {
    slug: 'farther-light', hero: 'space-hero', poster: 'space-poster',
    stills: {
      '1-1': 'space-1-1', '1-2': 'space-1-2', '1-3': 'space-1-3', '1-4': 'space-1-4',
      '2-1': 'space-2-1', '2-2': 'space-2-2', '2-3': 'space-2-3', '2-4': 'space-2-4', '2-5': 'space-2-5',
    },
  },
  {
    slug: 'fathom-line', hero: 'sea-hero', poster: 'sea-3-1',
    stills: {
      '1-1': 'sea-1-1', '1-2': 'sea-1-2', '1-3': 'sea-1-3',
      '2-1': 'sea-2-1', '2-2': 'sea-2-2', '2-3': 'sea-2-3',
      '3-1': 'sea-3-1', '3-2': 'sea-3-2', '3-3': 'sea-3-3',
    },
  },
  {
    slug: 'epoque-of-light', hero: 'art-hero', poster: 'art-poster',
    stills: {
      '1-1': 'art-1-1', '1-2': 'art-1-2', '1-3': 'art-1-3', '1-4': 'art-1-4',
      '2-1': 'art-2-1', '2-2': 'art-2-2', '2-3': 'art-2-3', '2-4': 'art-2-4',
    },
  },
  {
    slug: 'pollen-and-wing', hero: 'bug-hero', poster: 'bug-poster',
    stills: {
      '1-1': 'bug-1-1', '1-2': 'bug-1-2', '1-3': 'bug-1-3',
      '2-1': 'bug-2-1', '2-2': 'bug-2-2', '2-3': 'bug-2-3',
    },
  },
  {
    slug: 'caldera-and-ice', hero: 'geo-hero', poster: 'geo-poster',
    stills: {
      '1-1': 'geo-1-1', '1-2': 'geo-1-2', '1-3': 'geo-1-3',
      '2-1': 'geo-2-1', '2-2': 'geo-2-2', '2-3': 'geo-2-3',
    },
  },
];

// Custom white-on-transparent title logos using installed open typefaces:
// - Inter Display (SIL OFL 1.1: https://github.com/rsms/inter/blob/master/LICENSE.txt)
// - DejaVu Serif / Sans Condensed / Sans Mono (Bitstream Vera / Arev permissive license: https://dejavu-fonts.github.io/License.html)
const SVG = (body, w = 800, h = 260) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}"><g fill="#ffffff">${body}</g></svg>`;

const OFL_INTER = {
  maker: 'Generated by scripts/demo-art.mjs (Inter Display)',
  licence: 'SIL OFL 1.1',
  page: 'https://github.com/rsms/inter/blob/master/LICENSE.txt',
};
const DEJAVU_LIC = {
  maker: 'Generated by scripts/demo-art.mjs (DejaVu)',
  licence: 'Bitstream Vera / Arev (open typeface)',
  page: 'https://dejavu-fonts.github.io/License.html',
};
const MIXED_LIC = {
  maker: 'Generated by scripts/demo-art.mjs (Inter Display + DejaVu)',
  licence: 'SIL OFL 1.1 / Bitstream Vera',
  page: 'https://github.com/rsms/inter/blob/master/LICENSE.txt',
};

export const LOGOS = {
  'elephants-dream': {
    ...MIXED_LIC, title: 'Elephants Dream title logo',
    svg: SVG(`
      <text x="400" y="96" text-anchor="middle" font-family="DejaVu Sans Mono" font-weight="700" font-size="48" letter-spacing="14">ELEPHANTS</text>
      <line x1="165" y1="116" x2="635" y2="116" stroke="#ffffff" stroke-width="2" opacity="0.75"/>
      <rect x="389" y="109" width="22" height="14"/>
      <text x="400" y="176" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="56" letter-spacing="28">DREAM</text>
    `),
  },
  'big-buck-bunny': {
    ...OFL_INTER, title: 'Big Buck Bunny title logo',
    svg: SVG(`
      <text x="400" y="98" text-anchor="middle" font-family="Inter Display" font-weight="900" font-size="64" letter-spacing="3">BIG BUCK</text>
      <text x="400" y="172" text-anchor="middle" font-family="Inter Display" font-weight="900" font-style="italic" font-size="78" letter-spacing="6">BUNNY</text>
      <polygon points="220,188 232,182 244,188 232,194" opacity="0.9"/>
      <line x1="256" y1="188" x2="544" y2="188" stroke="#ffffff" stroke-width="3" opacity="0.9"/>
      <polygon points="556,188 568,182 580,188 568,194" opacity="0.9"/>
    `),
  },
  'sintel': {
    ...DEJAVU_LIC, title: 'Sintel title logo',
    svg: SVG(`
      <text x="400" y="132" text-anchor="middle" font-family="DejaVu Serif" font-weight="700" font-size="96" letter-spacing="26">SINTEL</text>
      <polygon points="150,158 400,151 650,158 400,165" opacity="0.9"/>
    `),
  },
  'tears-of-steel': {
    ...MIXED_LIC, title: 'Tears of Steel title logo',
    svg: SVG(`
      <text x="400" y="98" text-anchor="middle" font-family="Inter Display" font-weight="800" font-size="54" letter-spacing="10">TEARS <tspan font-weight="300" font-size="38">OF</tspan></text>
      <line x1="175" y1="114" x2="625" y2="114" stroke="#ffffff" stroke-width="2.5"/>
      <text x="400" y="182" text-anchor="middle" font-family="DejaVu Sans Condensed" font-weight="700" font-size="78" letter-spacing="22">STEEL</text>
    `),
  },
  'cosmos-laundromat': {
    ...MIXED_LIC, title: 'Cosmos Laundromat title logo',
    svg: SVG(`
      <circle cx="400" cy="40" r="16" fill="none" stroke="#ffffff" stroke-width="3" opacity="0.9"/>
      <circle cx="400" cy="40" r="5"/>
      <text x="400" y="114" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="54" letter-spacing="18">COSMOS</text>
      <text x="400" y="180" text-anchor="middle" font-family="DejaVu Serif" font-style="italic" font-weight="700" font-size="60" letter-spacing="3">Laundromat</text>
    `),
  },
  'glass-half': {
    ...OFL_INTER, title: 'Glass Half title logo',
    svg: SVG(`
      <text x="382" y="142" text-anchor="end" font-family="Inter Display" font-weight="200" font-size="88" letter-spacing="6">GLASS</text>
      <line x1="404" y1="72" x2="404" y2="152" stroke="#ffffff" stroke-width="2.5" opacity="0.8"/>
      <text x="426" y="142" text-anchor="start" font-family="Inter Display" font-weight="900" font-size="88" letter-spacing="2">HALF</text>
    `),
  },
  'the-daily-dweebs': {
    ...OFL_INTER, title: 'The Daily Dweebs title logo',
    svg: SVG(`
      <text x="400" y="84" text-anchor="middle" font-family="Inter Display" font-weight="600" font-size="30" letter-spacing="14">THE DAILY</text>
      <g transform="rotate(-3 400 148)">
        <text x="400" y="164" text-anchor="middle" font-family="Inter Display" font-weight="900" font-style="italic" font-size="86" letter-spacing="4">DWEEBS</text>
      </g>
    `),
  },
  'hero': {
    ...DEJAVU_LIC, title: 'Hero title logo',
    svg: SVG(`
      <line x1="110" y1="118" x2="195" y2="118" stroke="#ffffff" stroke-width="4"/>
      <line x1="135" y1="132" x2="190" y2="132" stroke="#ffffff" stroke-width="2"/>
      <text x="400" y="152" text-anchor="middle" font-family="DejaVu Serif" font-weight="700" font-style="italic" font-size="108" letter-spacing="10">HERO</text>
      <line x1="605" y1="118" x2="690" y2="118" stroke="#ffffff" stroke-width="4"/>
      <line x1="610" y1="132" x2="665" y2="132" stroke="#ffffff" stroke-width="2"/>
    `),
  },
  'spring': {
    ...DEJAVU_LIC, title: 'Spring title logo',
    svg: SVG(`
      <text x="400" y="132" text-anchor="middle" font-family="DejaVu Serif" font-weight="400" font-size="84" letter-spacing="26">SPRING</text>
      <path d="M 240,164 Q 400,144 560,164" fill="none" stroke="#ffffff" stroke-width="2.2" opacity="0.85"/>
      <circle cx="400" cy="154" r="4.5"/>
    `),
  },
  'coffee-run': {
    ...OFL_INTER, title: 'Coffee Run title logo',
    svg: SVG(`
      <text x="400" y="106" text-anchor="middle" font-family="Inter Display" font-weight="700" font-style="italic" font-size="68" letter-spacing="10">COFFEE</text>
      <line x1="215" y1="124" x2="585" y2="124" stroke="#ffffff" stroke-width="2.5" opacity="0.85"/>
      <text x="400" y="182" text-anchor="middle" font-family="Inter Display" font-weight="300" font-style="italic" font-size="62" letter-spacing="22">RUN</text>
    `),
  },
  'sprite-fright': {
    ...DEJAVU_LIC, title: 'Sprite Fright title logo',
    svg: SVG(`
      <rect x="170" y="42" width="460" height="4" opacity="0.9"/>
      <text x="400" y="114" text-anchor="middle" font-family="DejaVu Serif Condensed" font-weight="700" font-size="72" letter-spacing="14">SPRITE</text>
      <text x="400" y="182" text-anchor="middle" font-family="DejaVu Serif Condensed" font-weight="700" font-size="72" letter-spacing="18">FRIGHT</text>
      <rect x="170" y="198" width="460" height="4" opacity="0.9"/>
    `),
  },
  'charge': {
    ...OFL_INTER, title: 'Charge title logo',
    svg: SVG(`
      <text x="400" y="138" text-anchor="middle" font-family="Inter Display" font-weight="900" font-style="italic" font-size="98" letter-spacing="8">CHARGE</text>
      <polygon points="155,164 430,154 415,170 645,160 390,178 405,164" opacity="0.95"/>
    `),
  },
  'wing-it': {
    ...OFL_INTER, title: 'Wing It! title logo',
    svg: SVG(`
      <g transform="rotate(-4 400 120)">
        <text x="400" y="144" text-anchor="middle" font-family="Inter Display" font-weight="900" font-style="italic" font-size="96" letter-spacing="4">WING IT!</text>
        <path d="M 165,172 Q 400,148 635,166" fill="none" stroke="#ffffff" stroke-width="5" stroke-linecap="round"/>
      </g>
    `),
  },
  'singularity': {
    ...OFL_INTER, title: 'Singularity title logo',
    svg: SVG(`
      <path d="M 328,72 A 74,22 0 0 1 472,72" fill="none" stroke="#ffffff" stroke-width="2.6" opacity="0.9"/>
      <circle cx="400" cy="60" r="5.5"/>
      <text x="400" y="142" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="68" letter-spacing="18">SINGULARITY</text>
      <line x1="150" y1="164" x2="650" y2="164" stroke="#ffffff" stroke-width="1.6" opacity="0.7"/>
    `),
  },
  'tour-of-the-moon': {
    ...OFL_INTER, title: 'Tour of the Moon title logo',
    svg: SVG(`
      <text x="400" y="88" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="34" letter-spacing="14">TOUR OF THE</text>
      <text x="400" y="176" text-anchor="middle" font-family="Inter Display" font-weight="800" font-size="92" letter-spacing="20">MOON</text>
    `),
  },
  'a-trip-to-the-moon': {
    ...DEJAVU_LIC, title: 'A Trip to the Moon title logo',
    svg: SVG(`
      <text x="400" y="72" text-anchor="middle" font-family="DejaVu Serif" font-weight="700" font-size="44" letter-spacing="14">A TRIP</text>
      <line x1="235" y1="103" x2="328" y2="103" stroke="#ffffff" stroke-width="1.6" opacity="0.8"/>
      <text x="400" y="112" text-anchor="middle" font-family="DejaVu Serif" font-style="italic" font-size="30" letter-spacing="4">to the</text>
      <line x1="472" y1="103" x2="565" y2="103" stroke="#ffffff" stroke-width="1.6" opacity="0.8"/>
      <text x="400" y="194" text-anchor="middle" font-family="DejaVu Serif" font-weight="700" font-size="78" letter-spacing="20">MOON</text>
    `),
  },
  'caminandes': {
    ...OFL_INTER, title: 'Caminandes title logo',
    svg: SVG(`
      <text x="400" y="132" text-anchor="middle" font-family="Inter Display" font-weight="900" font-size="70" letter-spacing="6">CAMINANDES</text>
      <polyline points="165,168 230,148 270,164 330,144 390,164 460,142 520,164 575,148 635,168" fill="none" stroke="#ffffff" stroke-width="3.2" stroke-linejoin="round" opacity="0.9"/>
    `),
  },
  'orbital-horizon': {
    ...OFL_INTER, title: 'Orbital Horizon title logo',
    svg: SVG(`
      <text x="400" y="106" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="68" letter-spacing="22">ORBITAL</text>
      <line x1="170" y1="128" x2="630" y2="128" stroke="#ffffff" stroke-width="2" opacity="0.8"/>
      <text x="400" y="176" text-anchor="middle" font-family="Inter Display" font-weight="700" font-size="38" letter-spacing="26">HORIZON</text>
    `),
  },
  'iron-meridian': {
    ...MIXED_LIC, title: 'Iron Meridian title logo',
    svg: SVG(`
      <text x="400" y="108" text-anchor="middle" font-family="Inter Display" font-weight="900" font-size="76" letter-spacing="22">IRON</text>
      <rect x="330" y="124" width="140" height="4" opacity="0.9"/>
      <text x="400" y="176" text-anchor="middle" font-family="DejaVu Sans Mono" font-weight="400" font-size="40" letter-spacing="16">MERIDIAN</text>
    `),
  },
  'farther-light': {
    ...OFL_INTER, title: 'Farther Light title logo',
    svg: SVG(`
      <text x="400" y="104" text-anchor="middle" font-family="Inter Display" font-weight="200" font-size="66" letter-spacing="20">FARTHER</text>
      <polygon points="400,115 404,126 415,130 404,134 400,145 396,134 385,130 396,126"/>
      <text x="400" y="192" text-anchor="middle" font-family="Inter Display" font-weight="500" font-size="48" letter-spacing="28">LIGHT</text>
    `),
  },
  'fathom-line': {
    ...OFL_INTER, title: 'Fathom Line title logo',
    svg: SVG(`
      <text x="400" y="104" text-anchor="middle" font-family="Inter Display" font-weight="700" font-size="68" letter-spacing="18">FATHOM</text>
      <line x1="160" y1="128" x2="640" y2="128" stroke="#ffffff" stroke-width="2" opacity="0.85"/>
      <line x1="220" y1="122" x2="220" y2="134" stroke="#ffffff" stroke-width="2" opacity="0.85"/>
      <line x1="340" y1="122" x2="340" y2="134" stroke="#ffffff" stroke-width="2" opacity="0.85"/>
      <line x1="460" y1="122" x2="460" y2="134" stroke="#ffffff" stroke-width="2" opacity="0.85"/>
      <line x1="580" y1="122" x2="580" y2="134" stroke="#ffffff" stroke-width="2" opacity="0.85"/>
      <text x="400" y="178" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="44" letter-spacing="32">LINE</text>
    `),
  },
  'epoque-of-light': {
    ...DEJAVU_LIC, title: 'Époque of Light title logo',
    svg: SVG(`
      <text x="400" y="96" text-anchor="middle" font-family="DejaVu Serif" font-weight="400" font-size="66" letter-spacing="16">ÉPOQUE</text>
      <line x1="250" y1="128" x2="352" y2="128" stroke="#ffffff" stroke-width="1.5" opacity="0.75"/>
      <text x="400" y="137" text-anchor="middle" font-family="DejaVu Serif" font-style="italic" font-size="30" letter-spacing="4">of</text>
      <line x1="448" y1="128" x2="550" y2="128" stroke="#ffffff" stroke-width="1.5" opacity="0.75"/>
      <text x="400" y="202" text-anchor="middle" font-family="DejaVu Serif" font-weight="700" font-size="58" letter-spacing="22">LIGHT</text>
    `),
  },
  'pollen-and-wing': {
    ...MIXED_LIC, title: 'Pollen and Wing title logo',
    svg: SVG(`
      <text x="400" y="96" text-anchor="middle" font-family="DejaVu Serif" font-weight="400" font-size="56" letter-spacing="16">POLLEN</text>
      <line x1="245" y1="123" x2="345" y2="123" stroke="#ffffff" stroke-width="1.6" opacity="0.75"/>
      <text x="400" y="133" text-anchor="middle" font-family="DejaVu Serif" font-style="italic" font-size="30">and</text>
      <line x1="455" y1="123" x2="555" y2="123" stroke="#ffffff" stroke-width="1.6" opacity="0.75"/>
      <text x="400" y="192" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="58" letter-spacing="24">WING</text>
    `),
  },
  'caldera-and-ice': {
    ...OFL_INTER, title: 'Caldera and Ice title logo',
    svg: SVG(`
      <text x="400" y="104" text-anchor="middle" font-family="Inter Display" font-weight="900" font-size="68" letter-spacing="12">CALDERA</text>
      <line x1="230" y1="126" x2="570" y2="118" stroke="#ffffff" stroke-width="3" opacity="0.9"/>
      <text x="400" y="178" text-anchor="middle" font-family="Inter Display" font-weight="300" font-size="48" letter-spacing="24">AND ICE</text>
    `),
  },
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const lastByHost = new Map();

async function politeFetch(url) {
  const host = new URL(url).host;
  const gap = host.includes('wikimedia') ? 1600 : 400;
  const wait = Math.max(0, (lastByHost.get(host) ?? 0) + gap - Date.now());
  if (wait > 0) await sleep(wait);
  for (let attempt = 1; attempt <= 4; attempt++) {
    lastByHost.set(host, Date.now());
    const res = await fetch(url, { headers: { 'User-Agent': UA }, signal: AbortSignal.timeout(30000) });
    if (res.ok) return Buffer.from(await res.arrayBuffer());
    if (res.status === 429 || res.status >= 500) {
      await sleep(2500 * attempt);
      continue;
    }
    throw new Error(`HTTP ${res.status} for ${url}`);
  }
  throw new Error(`Failed after retries: ${url}`);
}

async function ensureSource(key) {
  const src = SOURCES[key];
  if (!src) throw new Error(`Unknown source: ${key}`);
  const folder = join(DL_ROOT, key);
  const ext = /\.png(?:\?|$)/i.test(src.url) ? 'png' : 'jpg';
  const raw = join(folder, `raw.${ext}`);
  if (existsSync(raw) && statSync(raw).size > 2000) return raw;
  mkdirSync(folder, { recursive: true });
  const bytes = await politeFetch(src.url);
  if (bytes.length < 2000) throw new Error(`Too small (${bytes.length}B): ${src.url}`);
  writeFileSync(raw, bytes);
  // Verify downloaded file with ffprobe only.
  const dims = execFileSync('ffprobe', ['-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=width,height', '-of', 'csv=p=0', raw], { encoding: 'utf8' }).trim();
  if (!/^\d+,\d+$/.test(dims)) throw new Error(`ffprobe failed for ${key}: ${dims}`);
  console.log(`DL  ${key.padEnd(18)} ${dims.padEnd(11)} ${(bytes.length / 1024).toFixed(0)}KB`);
  return raw;
}

function renderJpg(rawPath, outPath, w, h, q, preCrop = null) {
  mkdirSync(dirname(outPath), { recursive: true });
  const chain = [
    preCrop,
    `scale=${w}:${h}:force_original_aspect_ratio=increase:flags=lanczos`,
    `crop=${w}:${h}`,
  ].filter(Boolean).join(',');
  // yuvj420p requires even height; use yuvj422p for odd heights (780x439, 500x281) so dimensions stay exact.
  const pixFmt = (h % 2 === 0 && w % 2 === 0) ? 'yuvj420p' : 'yuvj422p';
  execFileSync('nice', [
    '-n', '19', 'ffmpeg', '-y', '-v', 'error', '-threads', '2',
    '-i', rawPath,
    '-vf', chain,
    '-map_metadata', '-1',
    '-pix_fmt', pixFmt,
    '-q:v', q,
    '-frames:v', '1',
    '-update', '1',
    outPath,
  ]);
}

function pngAlphaBounds(buf) {
  let pos = 8, w = 0, h = 0;
  const idats = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.subarray(pos + 4, pos + 8).toString('ascii');
    const data = buf.subarray(pos + 8, pos + 8 + len);
    if (type === 'IHDR') { w = data.readUInt32BE(0); h = data.readUInt32BE(4); }
    else if (type === 'IDAT') idats.push(data);
    pos += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idats));
  const stride = w * 4;
  const recon = Buffer.alloc(h * stride);
  const paeth = (a, b, c) => {
    const p = a + b - c;
    const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
  };
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)];
    const rowOff = y * (stride + 1) + 1;
    const outOff = y * stride;
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? recon[outOff + x - 4] : 0;
      const b = y > 0 ? recon[outOff - stride + x] : 0;
      const c = (x >= 4 && y > 0) ? recon[outOff - stride + x - 4] : 0;
      let val = raw[rowOff + x];
      if (f === 1) val = (val + a) & 255;
      else if (f === 2) val = (val + b) & 255;
      else if (f === 3) val = (val + ((a + b) >> 1)) & 255;
      else if (f === 4) val = (val + paeth(a, b, c)) & 255;
      recon[outOff + x] = val;
    }
  }
  let minX = w, minY = h, maxX = -1, maxY = -1;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      if (recon[y * stride + x * 4 + 3] > 8) {
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
    }
  }
  const pad = 4;
  const x0 = Math.max(0, minX - pad), y0 = Math.max(0, minY - pad);
  const x1 = Math.min(w, maxX + 1 + pad), y1 = Math.min(h, maxY + 1 + pad);
  return { x: x0, y: y0, cw: x1 - x0, ch: y1 - y0 };
}

function buildLogos() {
  const work = join(DL_ROOT, '_logos');
  mkdirSync(work, { recursive: true });
  mkdirSync(join(ART_DIR, 'logo'), { recursive: true });
  const ratios = {};
  for (const [slug, spec] of Object.entries(LOGOS)) {
    const svg = join(work, `${slug}.svg`);
    const full = join(work, `${slug}-full.png`);
    const out = join(ART_DIR, 'logo', `${slug}.png`);
    writeFileSync(svg, spec.svg);
    execFileSync('nice', ['-n', '19', 'rsvg-convert', '-f', 'png', '-o', full, svg]);
    const { x, y, cw, ch } = pngAlphaBounds(readFileSync(full));
    const scale = cw > 500 ? ',scale=500:-1:flags=lanczos' : '';
    execFileSync('nice', [
      '-n', '19', 'ffmpeg', '-y', '-v', 'error', '-threads', '2',
      '-i', full,
      '-vf', `crop=${cw}:${ch}:${x}:${y}${scale}`,
      '-map_metadata', '-1',
      '-compression_level', '9',
      '-frames:v', '1',
      '-update', '1',
      out,
    ]);
    const [w, h] = execFileSync('ffprobe', ['-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=width,height', '-of', 'csv=p=0', out], { encoding: 'utf8' }).trim().split(',').map(Number);
    ratios[slug] = Number((w / h).toFixed(3));
  }
  return ratios;
}

function creditEntries() {
  const rows = [];
  for (const t of TITLES_ART) {
    const hSrc = SOURCES[t.hero];
    const pSrc = SOURCES[t.poster];
    const lSrc = LOGOS[t.slug];
    rows.push({ file: `hero/${t.slug}.jpg`, ...hSrc });
    rows.push({ file: `clean/${t.slug}.jpg`, ...hSrc });
    rows.push({ file: `poster/${t.slug}.jpg`, ...pSrc });
    rows.push({ file: `logo/${t.slug}.png`, title: lSrc.title, maker: lSrc.maker, licence: lSrc.licence, page: lSrc.page });
    for (const [ep, key] of Object.entries(t.stills ?? {})) {
      const sSrc = SOURCES[key];
      rows.push({ file: `still/${t.slug}-${ep}.jpg`, ...sSrc });
    }
  }
  rows.sort((a, b) => a.file.localeCompare(b.file));
  return rows;
}

const CC_BY_URLS = {
  'CC BY 2.0': 'https://creativecommons.org/licenses/by/2.0/',
  'CC BY 2.5': 'https://creativecommons.org/licenses/by/2.5/',
  'CC BY 3.0': 'https://creativecommons.org/licenses/by/3.0/',
  'CC BY 4.0': 'https://creativecommons.org/licenses/by/4.0/',
};
const formatLicence = (licence) => (CC_BY_URLS[licence] ? `${licence} (${CC_BY_URLS[licence]})` : licence);

export function renderCredits() {
  const rows = creditEntries();
  const esc = (s) => String(s).replace(/\|/g, '\\|');
  const lines = [
    '# Artwork Credits',
    '',
    'Every image in `site/art/` is either Creative Commons Attribution (CC BY), CC0 1.0, public domain, or generated by `scripts/demo-art.mjs` with open typefaces (SIL OFL 1.1 / Bitstream Vera). No NC, ND, or SA media is used. All pictures were cropped, made smaller and saved anew.',
    '',
    '| File | Title | Maker | Licence | Source |',
    '| --- | --- | --- | --- | --- |',
    ...rows.map((r) => `| \`${r.file}\` | ${esc(r.title)} | ${esc(r.maker)} | ${esc(formatLicence(r.licence))} | ${esc(r.page)} |`),
    '',
  ];
  return { text: lines.join('\n'), count: rows.length };
}

function writeCredits() {
  const { text, count } = renderCredits();
  writeFileSync(join(ART_DIR, 'CREDITS.md'), text);
  return count;
}

function walkArt(dir = ART_DIR) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return walkArt(p);
    return [relative(ART_DIR, p).replace(/\\/g, '/')];
  }).filter((f) => f !== 'CREDITS.md').sort();
}

function verifyArt() {
  const onDisk = walkArt();
  const credits = readFileSync(join(ART_DIR, 'CREDITS.md'), 'utf8');
  const listed = [...credits.matchAll(/^\|\s*`([^`]+)`\s*\|/gm)].map((m) => m[1]).sort();
  const missingFromCredits = onDisk.filter((f) => !listed.includes(f));
  const missingOnDisk = listed.filter((f) => !onDisk.includes(f));
  if (missingFromCredits.length) throw new Error(`Not in CREDITS.md: ${missingFromCredits.join(', ')}`);
  if (missingOnDisk.length) throw new Error(`Listed in CREDITS.md but missing: ${missingOnDisk.join(', ')}`);

  let totalBytes = 0;
  const byDir = {};
  for (const rel of onDisk) {
    const full = join(ART_DIR, rel);
    const sz = statSync(full).size;
    totalBytes += sz;
    const dir = rel.split('/')[0];
    byDir[dir] = (byDir[dir] ?? 0) + sz;
    const [w, h] = execFileSync('ffprobe', ['-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=width,height', '-of', 'csv=p=0', full], { encoding: 'utf8' }).trim().split(',').map(Number);
    if (dir === 'hero' && (w !== 1920 || h !== 1080)) throw new Error(`Bad hero dims ${rel}: ${w}x${h}`);
    if (dir === 'clean' && (w !== 780 || h !== 439)) throw new Error(`Bad clean dims ${rel}: ${w}x${h}`);
    if (dir === 'poster' && (w !== 780 || h !== 1170)) throw new Error(`Bad poster dims ${rel}: ${w}x${h}`);
    if (dir === 'still' && (w !== 500 || h !== 281)) throw new Error(`Bad still dims ${rel}: ${w}x${h}`);
    if (dir === 'logo' && w > 500) throw new Error(`Logo wider than 500px ${rel}: ${w}x${h}`);
  }
  const mb = (totalBytes / 1e6).toFixed(2);
  console.log(`CHECK OK: ${onDisk.length} files, total=${mb} MB (${totalBytes} B)`);
  for (const [k, v] of Object.entries(byDir)) console.log(`  ${k.padEnd(8)} ${(v / 1e6).toFixed(2)} MB`);
  if (totalBytes >= MAX_ART_BYTES) throw new Error(`site/art exceeds 7 MB: ${totalBytes} B`);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const mode = process.argv[2] ?? 'all';
  if (mode === '--check') {
    verifyArt();
  } else if (mode === '--credits-only') {
    const n = writeCredits();
    console.log(`Wrote CREDITS.md (${n} files)`);
    verifyArt();
  } else if (mode === '--logos-only') {
    const ratios = buildLogos();
    writeCredits();
    console.log('LOGO_RATIOS=' + JSON.stringify(ratios));
  } else {
    const neededKeys = new Set();
    for (const t of TITLES_ART) {
      neededKeys.add(t.hero);
      neededKeys.add(t.poster);
      for (const k of Object.values(t.stills ?? {})) neededKeys.add(k);
    }
    const rawPaths = {};
    for (const key of neededKeys) {
      rawPaths[key] = await ensureSource(key);
    }
    for (const t of TITLES_ART) {
      const hSrc = SOURCES[t.hero];
      const pSrc = SOURCES[t.poster];
      renderJpg(rawPaths[t.hero], join(ART_DIR, 'hero', `${t.slug}.jpg`), 1920, 1080, Q_HERO, hSrc.preCrop);
      renderJpg(rawPaths[t.hero], join(ART_DIR, 'clean', `${t.slug}.jpg`), 780, 439, Q_CLEAN, hSrc.preCrop);
      renderJpg(rawPaths[t.poster], join(ART_DIR, 'poster', `${t.slug}.jpg`), 780, 1170, Q_POSTER, pSrc.preCrop);
      for (const [ep, key] of Object.entries(t.stills ?? {})) {
        const sSrc = SOURCES[key];
        renderJpg(rawPaths[key], join(ART_DIR, 'still', `${t.slug}-${ep}.jpg`), 500, 281, Q_STILL, sSrc.preCrop);
      }
      console.log(`ART ${t.slug}`);
    }
    const ratios = buildLogos();
    const n = writeCredits();
    console.log(`Wrote CREDITS.md (${n} files)`);
    console.log('LOGO_RATIOS=' + JSON.stringify(ratios));
    verifyArt();
  }
}
