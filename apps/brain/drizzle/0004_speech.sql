ALTER TABLE `messages` ADD `speech_unsafe` integer DEFAULT false NOT NULL;--> statement-breakpoint
-- Rows written before the speech flag: tainted counts as unsafe to speak (conservative).
UPDATE `messages` SET `speech_unsafe` = `tainted`;
