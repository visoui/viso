-- Users by age.
CREATE TABLE users (
    id SERIAL PRIMARY KEY,
    name VARCHAR(100) NOT NULL,
    "Quoted Col" text DEFAULT 'it''s',
    created_at TIMESTAMP DEFAULT now()
);

/* multi
   line */
select u.name, count(*) AS n
FROM users u
LEFT JOIN orders o ON o.user_id = u.id
WHERE u.age BETWEEN 18 AND 65 AND u.name LIKE 'A%'
GROUP BY u.name
ORDER BY n DESC
LIMIT 10;

INSERT INTO notes (body) VALUES ('first line
second line');
