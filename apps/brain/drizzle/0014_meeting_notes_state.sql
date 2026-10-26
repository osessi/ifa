ALTER TABLE `meeting_episodes` ADD `line_from` integer DEFAULT -1 NOT NULL;--> statement-breakpoint
ALTER TABLE `meeting_episodes` ADD `line_to` integer DEFAULT -1 NOT NULL;--> statement-breakpoint
ALTER TABLE `meetings` ADD `notes_state` text DEFAULT 'done' NOT NULL;