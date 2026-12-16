-- Camera-applicable settings, one column per writable 0xD185 cell.
-- Comments carry the recipe-converter parse rule; value domains and
-- wire encodings are enforced by apply_settings.
-- NULL = the source recipe does not state the setting; only stated
-- values are stored, never defaults.
CREATE TABLE settings (
    id                       INTEGER PRIMARY KEY,
    -- source page the recipe was imported from
    url                      TEXT NOT NULL,

    -- recipe variant; nth recipe block on the page
    variant_index            INTEGER NOT NULL,

    -- site domain
    seed                     TEXT NOT NULL,

    -- recipe name as published
    title                    TEXT NOT NULL,

    -- e.g. "X-T5", if stated
    camera                   TEXT,

    -- X-Trans generation; stated, or inferred from the camera model
    -- or from settings only newer generations offer
    sensor                   TEXT NOT NULL,

    -- cell 5; printed "+1 1/3" -> milli-EV on the hardware 1/3-EV
    -- grid (rawst-link profile.rs EXPOSURE_BIAS_STEPS_MILLI_EV:
    -- 1/3 -> 333, 2/3 -> 667)
    exposure_compensation    INTEGER,

    -- cell 6; printed DR100/DR200/DR400
    dynamic_range            TEXT,

    -- cell 7; printed Off/Weak/Strong/Auto
    d_range_priority         TEXT,

    -- cell 8; printed simulation name ("Classic Chrome", "ACROS +R";
    -- filter suffix -> variant, also selects which columns apply)
    film_simulation          TEXT NOT NULL,

    -- cell 9; printed strength Off/Weak/Strong
    grain_effect             TEXT,

    -- cell 9; printed size Off/Small/Large
    grain_size               TEXT,

    -- cell 10; printed Off/Weak/Strong
    color_chrome_effect      TEXT,

    -- cell 25; printed Off/Weak/Strong
    color_chrome_fx_blue     TEXT,

    -- cell 12; printed mode name ("Daylight", "C1") or "5900K"
    -- (Kelvin literal also fills color_temperature_k)
    white_balance            TEXT,

    -- cell 15; Kelvin face value from the "5900K" literal
    color_temperature_k      INTEGER,

    -- cell 13; printed "Daylight +3R -2B" -> +3
    wb_shift_red             INTEGER,

    -- cell 14; same line, -2B -> -2
    wb_shift_blue            INTEGER,

    -- cell 16; printed "+2", halves allowed on newer bodies
    highlight_tone           INTEGER,

    -- cell 17; printed "-2", halves allowed on newer bodies
    shadow_tone              INTEGER,

    -- cell 18; printed "+4", color sims
    color                    INTEGER,

    -- cell 19; printed "-2"
    sharpness                INTEGER,

    -- cell 20; printed "-2", camera level (wire is a code table)
    noise_reduction          INTEGER,

    -- cell 27; printed "-5", "Off" means 0
    clarity                  INTEGER,

    -- cell 23; printed "Warm +2", legacy "Warm Black Image Tone +2"
    monochromatic_color_wc   INTEGER,

    -- cell 26; printed "Mag -4 / Grn +4" (positive toward green)
    monochromatic_color_mg   INTEGER,

    -- cell 21; printed "On"
    lens_modulation_on       INTEGER,

    -- cell 22; rarely printed
    color_space              TEXT,

    -- cell 24; printed Off/Weak/Strong
    smooth_skin              TEXT,

    -- cell 28; printed "On"
    digital_teleconv_on      INTEGER,

    -- cell 29; printed Off/Soft/Medium/Hard
    portrait_enhancer        TEXT,

    UNIQUE(url, variant_index)
);
