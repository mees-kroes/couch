// What happens when an episode ends.
export const COUNTDOWN_S = 10; // before the next one plays by itself
export const ASK_AFTER = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0]; // episodes in a row without a button pressed; 0 is never
export const ASK_AFTER_AT_FIRST = 3;

// MOCKED. How long it takes to change to another file that starts at once. Others take as long as a search.
export const SWITCH_MS = 1500;

// PROVISIONAL. After this long the animal on the loading screen starts to wonder.
export const LONG_WAIT_MS = 12000;
