CREATE VIRTUAL TABLE settings_fts USING fts5(
    title, camera, sensor, film_simulation, white_balance,
    content='settings', content_rowid='id', tokenize='porter unicode61'
);
CREATE TRIGGER settings_ai AFTER INSERT ON settings BEGIN
    INSERT INTO settings_fts(rowid, title, camera, sensor, film_simulation, white_balance)
    VALUES (new.id, COALESCE(new.title,''), COALESCE(new.camera,''), COALESCE(new.sensor,''), new.film_simulation, new.white_balance);
END;
CREATE TRIGGER settings_ad AFTER DELETE ON settings BEGIN
    INSERT INTO settings_fts(settings_fts, rowid, title, camera, sensor, film_simulation, white_balance)
    VALUES ('delete', old.id, COALESCE(old.title,''), COALESCE(old.camera,''), COALESCE(old.sensor,''), old.film_simulation, old.white_balance);
END;
CREATE TRIGGER settings_au AFTER UPDATE ON settings BEGIN
    INSERT INTO settings_fts(settings_fts, rowid, title, camera, sensor, film_simulation, white_balance)
    VALUES ('delete', old.id, COALESCE(old.title,''), COALESCE(old.camera,''), COALESCE(old.sensor,''), old.film_simulation, old.white_balance);
    INSERT INTO settings_fts(rowid, title, camera, sensor, film_simulation, white_balance)
    VALUES (new.id, COALESCE(new.title,''), COALESCE(new.camera,''), COALESCE(new.sensor,''), new.film_simulation, new.white_balance);
END;
CREATE INDEX idx_settings_seed ON settings(seed);
CREATE INDEX idx_settings_camera ON settings(camera);
