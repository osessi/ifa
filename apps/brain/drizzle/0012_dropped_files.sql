CREATE TABLE `dropped_files` (
	`id` text PRIMARY KEY NOT NULL,
	`path` text NOT NULL,
	`name` text NOT NULL,
	`sha256` text NOT NULL,
	`mime` text NOT NULL,
	`size` integer NOT NULL,
	`added_at` integer NOT NULL,
	`episode_id` text,
	`local_only` integer DEFAULT false NOT NULL,
	FOREIGN KEY (`episode_id`) REFERENCES `episodes`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `dropped_files_added_at_idx` ON `dropped_files` (`added_at`);--> statement-breakpoint
CREATE INDEX `dropped_files_sha256_idx` ON `dropped_files` (`sha256`);