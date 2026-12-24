//! Curated offline movie trivia deck shown during Ice Cream Break intermissions.

pub(super) struct Question {
    pub(super) prompt: &'static str,
    pub(super) choices: [&'static str; 4],
    pub(super) answer: usize,
    pub(super) fact: &'static str,
}

pub(super) const DECK: &[Question] = &[
    Question {
        prompt: "What was the mechanical shark nicknamed on the set of Jaws (1975)?",
        choices: ["Bruce", "Chomper", "Jawsy", "Finn"],
        answer: 0,
        fact: "Steven Spielberg named it Bruce after his lawyer, Bruce Ramer.",
    },
    Question {
        prompt: "What were the cascading green symbols in The Matrix (1999) actually scanned from?",
        choices: [
            "Japanese sushi recipes",
            "Morse code transcripts",
            "1980s BASIC manuals",
            "Subway timetables",
        ],
        answer: 0,
        fact: "Production designer Simon Whiteley scanned characters from his wife’s Japanese cookbooks.",
    },
    Question {
        prompt: "Which animal’s vocalisations formed the core of the T. rex roar in Jurassic Park?",
        choices: [
            "Baby elephant",
            "Bengal tiger",
            "Grizzly bear",
            "African lion",
        ],
        answer: 0,
        fact: "Sound designer Gary Rydstrom slowed down a baby elephant’s trumpet and layered tiger and alligator sounds.",
    },
    Question {
        prompt: "In Interstellar (2014), what real-world crop did Christopher Nolan plant 500 acres of?",
        choices: ["Corn", "Wheat", "Sunflowers", "Barley"],
        answer: 0,
        fact: "Nolan grew 500 acres of corn in Alberta—and sold the harvest afterward at a profit.",
    },
    Question {
        prompt: "Which movie was the first animated feature ever nominated for Best Picture at the Oscars?",
        choices: [
            "Beauty and the Beast",
            "Toy Story",
            "Snow White",
            "The Lion King",
        ],
        answer: 0,
        fact: "Beauty and the Beast (1991) broke the barrier nearly two decades before Up and Toy Story 3.",
    },
    Question {
        prompt: "What was used for the blood in Psycho’s famous 1960 shower scene?",
        choices: [
            "Chocolate syrup",
            "Corn syrup & red dye",
            "Tomato juice",
            "Beetroot extract",
        ],
        answer: 0,
        fact: "Bosco chocolate syrup read with richer contrast on black-and-white film stock than red fake blood.",
    },
    Question {
        prompt: "Which film pioneered the first fully computer-animated feature length movie in 1995?",
        choices: ["Toy Story", "Tron", "A Bug’s Life", "Antz"],
        answer: 0,
        fact: "Pixar’s render farm took up to 15 hours for a single complex frame of Toy Story.",
    },
    Question {
        prompt: "In Back to the Future, what appliance was originally planned to be the time machine?",
        choices: [
            "A refrigerator",
            "A phone booth",
            "A jukebox",
            "A vending machine",
        ],
        answer: 0,
        fact: "Robert Zemeckis switched it to a DeLorean so kids wouldn’t try climbing into real fridges.",
    },
    Question {
        prompt: "Which classic sci-fi movie’s iconic theme was performed using a five-note musical phrase?",
        choices: [
            "Close Encounters of the Third Kind",
            "2001: A Space Odyssey",
            "Blade Runner",
            "E.T. the Extra-Terrestrial",
        ],
        answer: 0,
        fact: "John Williams wrote hundreds of five-note motifs before Spielberg picked the famous D-E-C-C-G phrase.",
    },
    Question {
        prompt: "How many days of principal photography did all three Lord of the Rings films take together?",
        choices: ["438 days", "120 days", "210 days", "730 days"],
        answer: 0,
        fact: "Peter Jackson shot the entire trilogy back-to-back across New Zealand over 14 months.",
    },
    Question {
        prompt: "What real sound was used to create the hum of a lightsaber in Star Wars (1977)?",
        choices: [
            "Film projector motor & TV hum",
            "Electric guitar feedback",
            "Vacuum cleaner motor",
            "Microwave transformer",
        ],
        answer: 0,
        fact: "Ben Burtt combined an idling 35mm movie projector with interference from a picture-tube TV.",
    },
    Question {
        prompt: "Which 2019 film became the first non-English language movie to win Best Picture?",
        choices: [
            "Parasite",
            "Roma",
            "Crouching Tiger, Hidden Dragon",
            "Amélie",
        ],
        answer: 0,
        fact: "Bong Joon-ho’s Parasite won four Oscars, including Best Picture and Best Director.",
    },
    Question {
        prompt: "In The Godfather, which detail in the opening scene was completely improvised by Marlon Brando?",
        choices: [
            "Holding a stray cat",
            "Adjusting his tuxedo rose",
            "Whispering his lines",
            "Pouring espresso",
        ],
        answer: 0,
        fact: "Coppola found a stray cat on the Paramount lot and handed it to Brando moments before rolling.",
    },
    Question {
        prompt: "Which director famously filmed a 2015 action epic with over 80% practical stunts and real vehicles?",
        choices: [
            "George Miller",
            "Michael Bay",
            "Ridley Scott",
            "James Cameron",
        ],
        answer: 0,
        fact: "Mad Max: Fury Road built more than 150 working custom vehicles in the Namibian desert.",
    },
    Question {
        prompt: "In Alien (1979), how did Ridley Scott keep the cast’s shock genuine during the chestburster scene?",
        choices: [
            "He didn’t tell them what would happen",
            "He filmed them before rehearsals",
            "He triggered air horns off-camera",
            "He changed the script mid-take",
        ],
        answer: 0,
        fact: "The actors only knew ‘this thing emerges’—nobody expected the real blood spray.",
    },
    Question {
        prompt: "Which Studio Ghibli film was drawn almost entirely without a finished script before production started?",
        choices: [
            "Spirited Away",
            "My Neighbor Totoro",
            "Princess Mononoke",
            "Kiki’s Delivery Service",
        ],
        answer: 0,
        fact: "Hayao Miyazaki storyboarded Spirited Away as he went, letting the characters guide the story.",
    },
    Question {
        prompt: "What colour were Dorothy’s slippers in L. Frank Baum’s original 1900 novel The Wonderful Wizard of Oz?",
        choices: ["Silver", "Ruby", "Gold", "Emerald"],
        answer: 0,
        fact: "MGM changed them to ruby red in 1939 to show off vibrant three-strip Technicolor.",
    },
    Question {
        prompt: "How many actors have played James Bond in official Eon Productions feature films?",
        choices: ["6", "5", "7", "8"],
        answer: 0,
        fact: "Sean Connery, George Lazenby, Roger Moore, Timothy Dalton, Pierce Brosnan, and Daniel Craig.",
    },
    Question {
        prompt: "In Inception (2010), how was the rotating hotel hallway fight actually filmed?",
        choices: [
            "Inside a real giant spinning corridor",
            "With actors on green-screen wires",
            "Inside a zero-gravity aircraft",
            "Using miniature stop-motion doubles",
        ],
        answer: 0,
        fact: "The crew built a 100-foot motorised centrifuge hallway that spun a full 360 degrees.",
    },
    Question {
        prompt: "Which iconic 1982 sci-fi film’s famous ‘Tears in Rain’ monologue was partially rewritten by its actor?",
        choices: ["Blade Runner", "The Thing", "Tron", "Star Trek II"],
        answer: 0,
        fact: "Rutger Hauer trimmed the scripted speech the night before filming and added the final ‘tears in rain’ line.",
    },
    Question {
        prompt: "In The Shining (1980), what does Jack Torrance’s typewriter repeat for hundreds of pages?",
        choices: [
            "All work and no play makes Jack a dull boy",
            "Redrum over and over",
            "Here’s Johnny",
            "Come play with us",
        ],
        answer: 0,
        fact: "Kubrick had the line re-typed in different languages for international releases of the film.",
    },
    Question {
        prompt: "How long is the dialogue-free opening sequence of Pixar’s WALL-E (2008)?",
        choices: [
            "About 39 minutes",
            "About 12 minutes",
            "About 20 minutes",
            "About 55 minutes",
        ],
        answer: 0,
        fact: "Nearly the entire first act relies on Ben Burtt’s sound design and silent-comedy storytelling.",
    },
    Question {
        prompt: "In The Dark Knight (2008), which format did Christopher Nolan shoot major action sequences on?",
        choices: [
            "70mm IMAX film",
            "35mm VistaVision",
            "Early 4K digital",
            "16mm Kodak film",
        ],
        answer: 0,
        fact: "It was the first major studio narrative feature to shoot sequences with bulky IMAX cameras.",
    },
    Question {
        prompt: "What real-world object inspired the glowing red eye of HAL 9000 in 2001: A Space Odyssey?",
        choices: [
            "A wide-angle Nikon camera lens",
            "A submarine pressure gauge",
            "A traffic signal lamp",
            "A radar CRT screen",
        ],
        answer: 0,
        fact: "HAL’s face used a real Nikkor 8mm f/8 fisheye lens mounted behind an illuminated panel.",
    },
    Question {
        prompt: "Why did Monty Python and the Holy Grail use coconuts instead of real horses?",
        choices: [
            "They couldn’t afford real horses",
            "Horses were banned at the castles",
            "The cast was allergic to horses",
            "To fit narrower camera lenses",
        ],
        answer: 0,
        fact: "The tiny budget turned a cost-cutting gag into one of comedy’s most beloved running jokes.",
    },
    Question {
        prompt: "Which classic 1994 prison drama originally bombed at the box office before becoming #1 on IMDb?",
        choices: [
            "The Shawshank Redemption",
            "Pulp Fiction",
            "Forrest Gump",
            "Léon: The Professional",
        ],
        answer: 0,
        fact: "Strong word-of-mouth on VHS rentals and cable TV broadcasts turned it into a modern classic.",
    },
    Question {
        prompt: "What sound effect does the famous ‘Wilhelm Scream’ actually come from?",
        choices: [
            "A 1951 Western called Distant Drums",
            "A 1933 King Kong outtake",
            "A 1977 Star Wars foley session",
            "A 1940s radio play",
        ],
        answer: 0,
        fact: "Recorded for a man bitten by an alligator in Distant Drums, it has appeared in over 400 films.",
    },
    Question {
        prompt: "Which film holds the record for the most Academy Awards won (tied at 11 Oscars)?",
        choices: [
            "Ben-Hur, Titanic, and Return of the King",
            "The Godfather, Jaws, and Schindler’s List",
            "Star Wars, Avatar, and Oppenheimer",
            "Gone with the Wind, Lawrence of Arabia, and Dune",
        ],
        answer: 0,
        fact: "The Return of the King is the only one of the three to win every single category it was nominated in (11 for 11).",
    },
    Question {
        prompt: "In Dune (2021), how did the sound team capture the eerie voice of the giant sandworms?",
        choices: [
            "Underwater microphones in sand & brass tubes",
            "Slowed-down whale songs",
            "Subway trains in tunnels",
            "Synthesised modular noise",
        ],
        answer: 0,
        fact: "The team buried hydrophones in desert sand dunes and recorded reverberations through long metal pipes.",
    },
    Question {
        prompt: "In E.T. the Extra-Terrestrial (1982), what candy did Spielberg originally ask to use before Reese’s Pieces?",
        choices: ["M&M’s", "Skittles", "Jelly Beans", "Smarties"],
        answer: 0,
        fact: "Mars declined the tie-in—and Hershey’s Reese’s Pieces sales jumped roughly 65% after release.",
    },
];

#[derive(Clone, Debug)]
pub(super) struct TriviaSession {
    order: Vec<usize>,
    seed: u64,
    cursor: usize,
    pub(super) selected: Option<usize>,
    pub(super) answered: u32,
    pub(super) correct: u32,
}

impl Default for TriviaSession {
    fn default() -> Self {
        Self::new(0)
    }
}

impl TriviaSession {
    pub(super) fn new(seed: u128) -> Self {
        let mut order: Vec<usize> = (0..DECK.len()).collect();
        // Fisher-Yates shuffle using a lightweight LCG so every break starts fresh.
        let base_seed = (seed as u64) ^ ((seed >> 64) as u64) ^ 0x9e37_79b9_7f4a_7c15;
        let mut state = base_seed;
        for i in (1..order.len()).rev() {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = ((state >> 32) as usize) % (i + 1);
            order.swap(i, j);
        }
        Self {
            order,
            seed: base_seed,
            cursor: 0,
            selected: None,
            answered: 0,
            correct: 0,
        }
    }

    pub(super) fn current(&self) -> &'static Question {
        let idx = self.order.get(self.cursor).copied().unwrap_or(0);
        &DECK[idx % DECK.len()]
    }

    /// Shuffled display order of the 4 answer choices for the current question
    /// (mapping display slot `0..4` -> raw choice index in `Question::choices`).
    pub(super) fn choice_order(&self) -> [usize; 4] {
        let mut slots = [0usize, 1, 2, 3];
        let mut state = self
            .seed
            .wrapping_add((self.cursor as u64).wrapping_mul(0x517c_c1b7_2722_0a95));
        for i in (1..4).rev() {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = ((state >> 32) as usize) % (i + 1);
            slots.swap(i, j);
        }
        slots
    }

    /// Which display slot (`0..4`) holds the correct answer for the current question.
    pub(super) fn correct_slot(&self) -> usize {
        let target = self.current().answer;
        self.choice_order()
            .iter()
            .position(|&raw| raw == target)
            .unwrap_or(0)
    }

    pub(super) fn choose(&mut self, display_slot: usize) {
        if self.selected.is_some() || display_slot >= 4 {
            return;
        }
        self.selected = Some(display_slot);
        self.answered = self.answered.saturating_add(1);
        if display_slot == self.correct_slot() {
            self.correct = self.correct.saturating_add(1);
        }
    }

    pub(super) fn next_question(&mut self) {
        self.selected = None;
        if !self.order.is_empty() {
            self.cursor = (self.cursor + 1) % self.order.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trivia_deck_has_valid_answers_shuffled_slots_and_tracks_score() {
        assert!(DECK.len() >= 25);
        for q in DECK {
            assert!(!q.prompt.is_empty());
            assert!(q.answer < 4);
            assert!(!q.fact.is_empty());
        }
        let mut session = TriviaSession::new(42);
        let first_prompt = session.current().prompt;
        let correct = session.correct_slot();
        session.choose(correct);
        // Second click on same question is ignored until next_question.
        session.choose((correct + 1) % 4);
        assert_eq!((session.answered, session.correct), (1, 1));
        session.next_question();
        assert!(session.selected.is_none());
        assert_ne!(session.current().prompt, first_prompt);

        // Correct answers must distribute across all four display slots.
        let mut seen_slots = [false; 4];
        for _ in 0..DECK.len() {
            seen_slots[session.correct_slot()] = true;
            session.next_question();
        }
        assert!(seen_slots.iter().all(|&s| s));
    }
}
