-- Full-text index over memory_docs (external content). secure-delete makes deleted terms leave the shadow blobs.
CREATE VIRTUAL TABLE `memory_fts` USING fts5(text, content='memory_docs', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
--> statement-breakpoint
INSERT INTO `memory_fts`(`memory_fts`, `rank`) VALUES('secure-delete', 1);
--> statement-breakpoint
CREATE TRIGGER `memory_docs_fts_ai` AFTER INSERT ON `memory_docs` BEGIN
  INSERT INTO `memory_fts`(`rowid`, `text`) VALUES (new.`id`, new.`text`);
END;
--> statement-breakpoint
CREATE TRIGGER `memory_docs_fts_ad` AFTER DELETE ON `memory_docs` BEGIN
  INSERT INTO `memory_fts`(`memory_fts`, `rowid`, `text`) VALUES ('delete', old.`id`, old.`text`);
END;
--> statement-breakpoint
CREATE TRIGGER `memory_docs_fts_au` AFTER UPDATE OF `text` ON `memory_docs` BEGIN
  INSERT INTO `memory_fts`(`memory_fts`, `rowid`, `text`) VALUES ('delete', old.`id`, old.`text`);
  INSERT INTO `memory_fts`(`rowid`, `text`) VALUES (new.`id`, new.`text`);
END;
