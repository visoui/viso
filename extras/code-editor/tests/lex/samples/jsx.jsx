import React from 'react';

export function App({ items }) {
  const title = "List";
  return (
    <div className="app" id='main'>
      <Header title={title} onClick={() => alert(1)} />
      {items.map((item) => <Item key={item.id} {...item} />)}
      <p>
        text
      </p>
    </div>
  );
}
