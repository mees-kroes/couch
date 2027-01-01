// Profile picture editor: large moving face above, all animals in a grid, and one row of background colours below.
// Moving over an animal shows it large at once; OK keeps it. No save button, no upload, Back leaves it as last kept.
import { el, icon } from './dom.js';
import { ANIMALS, FACE_COLOURS, Life, colourHex, roundFace } from './face.js';
import { tr } from './language.js';
import { store } from './store.js';

export function facePicker(app, { hoverPreview = false, tv = false } = {}) {
  const { profile } = store.me;
  let keptAnimal = profile.animal || 'fox';
  let keptColour = profile.colour || 'own';
  let shownAnimal = keptAnimal;
  let shownColour = keptColour;

  const life = new Life({ greets: false, looks: true });
  const stage = el('div', { class: 'face-big' });

  const ownSwatchFill = (animal) => {
    const first = colourButtons[0];
    if (first) first.style.backgroundColor = colourHex(animal, 'own');
  };

  const paintPreview = (animal, colour) => {
    const sameAnimal = animal === shownAnimal && stage.firstChild;
    const sameColour = colour === shownColour && stage.firstChild;
    if (sameAnimal && sameColour) return;
    shownAnimal = animal;
    shownColour = colour;
    ownSwatchFill(animal);
    if (sameAnimal) {
      stage.firstChild.style.backgroundColor = colourHex(animal, colour);
      stage.firstChild.dataset.colour = colour;
      return;
    }
    const face = roundFace(animal, colour);
    stage.replaceChildren(face);
    life.wake(face);
  };

  const paintMarks = () => {
    animalButtons.forEach((btn, i) => {
      const on = ANIMALS[i] === keptAnimal;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    });
    colourButtons.forEach((btn, i) => {
      const on = FACE_COLOURS[i] === keptColour;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
      btn.replaceChildren(...on ? [icon('check')] : []);
    });
  };

  const keep = (animal, colour) => {
    keptAnimal = animal;
    keptColour = colour;
    paintMarks();
    paintPreview(keptAnimal, keptColour);
    app.setFace({ animal: keptAnimal, colour: keptColour });
  };

  const props = tv ? { tabindex: '-1' } : {};
  const animalButtons = ANIMALS.map((name) => {
    const btn = el('button', {
      type: 'button',
      class: 'face-tile',
      'data-animal': name,
      'aria-label': tr(`animal.${name}`),
      ...props,
      onclick: () => keep(name, keptColour),
    }, roundFace(name, 'own'));
    if (hoverPreview) {
      btn.addEventListener('mouseenter', () => paintPreview(name, keptColour));
      btn.addEventListener('focus', () => paintPreview(name, keptColour));
    }
    return btn;
  });

  const colourButtons = FACE_COLOURS.map((colour) => {
    const btn = el('button', {
      type: 'button',
      class: 'face-swatch',
      'data-colour': colour,
      'aria-label': tr(`colour.${colour}`),
      ...props,
      onclick: () => keep(keptAnimal, colour),
    });
    btn.style.backgroundColor = colourHex(keptAnimal, colour);
    if (hoverPreview) {
      btn.addEventListener('mouseenter', () => paintPreview(keptAnimal, colour));
      btn.addEventListener('focus', () => paintPreview(keptAnimal, colour));
    }
    return btn;
  });

  const grid = el('div', { class: 'face-grid', role: 'group', 'aria-label': tr('face.animals') }, animalButtons);
  const colours = el('div', { class: 'face-colours', role: 'group', 'aria-label': tr('face.colours') }, colourButtons);
  if (hoverPreview) {
    const restore = () => paintPreview(keptAnimal, keptColour);
    grid.addEventListener('mouseleave', restore);
    colours.addEventListener('mouseleave', restore);
  }

  paintMarks();
  paintPreview(keptAnimal, keptColour);

  const node = el('section', { class: 'face-pick', 'aria-label': tr('face.title') }, stage, grid, colours);

  // Splits the animal buttons into rows of `cols` for TV remote grid navigation.
  const animalRows = (cols) => {
    const out = [];
    for (let i = 0; i < animalButtons.length; i += cols) out.push(animalButtons.slice(i, i + cols));
    return out;
  };

  return {
    node,
    stage,
    grid,
    colours,
    animalButtons,
    colourButtons,
    animalRows,
    life,
    startIndex: Math.max(0, ANIMALS.indexOf(keptAnimal)),
    previewAnimal: (name) => paintPreview(name, keptColour),
    previewColour: (colour) => paintPreview(keptAnimal, colour),
    get kept() { return { animal: keptAnimal, colour: keptColour }; },
  };
}
